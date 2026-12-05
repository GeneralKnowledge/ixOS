//! The worker (first milestone PR 4, docs/relay-workshop-first-milestone.md):
//! runs this device's approved Workshop tasks, one at a time, each in a
//! child process of its own, and sends the requester its result.
//!
//! - **The child** is `relay work-child ROOM` (the program set with
//!   [`RelayCore::set_work_program`]): started with a cleared environment,
//!   in a fresh work room holding only the task's input, with nothing on
//!   stdin, stdout or stderr. It never opens Relay's data or keys. It is
//!   still this person's own user, so it is not a sandbox against the
//!   built-in worker's own code (W0's honest limit).
//! - **Ends:** the child finishing (`Completed`, its report sent whole in
//!   the `WorkResult`), failing (`Failed`), running past the task's
//!   `max_seconds` (`Failed`, `TimedOut`), this device's person stopping it
//!   (`relay work stop`, `Cancelled (worker)`), the requester asking
//!   (`Cancelled (requested)`), or the grants going while it runs
//!   (`Cancelled (revoked)`). A stop kills the child at once.
//! - **Measured:** the child's CPU time and highest memory from `/proc`,
//!   saved with the task about every second, so `relay work status` shows
//!   them while it runs. They are measured, not enforced: holding a run to
//!   the donation's CPU share and memory (a cgroup scope) is the next step,
//!   with the donation offer.
//! - **Journal first:** `Started` is committed before the child starts,
//!   and a task found Running when the runner starts (its process ended
//!   mid-run) becomes `Interrupted`, never run again by itself (W2).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use iroh_blobs::Hash;

use crate::hex::unhex;
use crate::model::RelayError;
use crate::pool::PoolError;
use crate::work_pool::{self, OutputFile, TaskView};
use crate::work_task::{self, CancelCause, Event, Failure, Outcome, Role, Task, TaskState, Usage};
use crate::RelayCore;

/// How often the child is looked at, and stop asks noticed.
const LOOK_EVERY: Duration = Duration::from_millis(50);
/// How often what it used is measured, and the requester's cancel looked
/// for in the journal.
const MEASURE_EVERY: Duration = Duration::from_millis(500);
/// How often what it used is saved with the task.
const SAVE_EVERY: Duration = Duration::from_secs(1);
/// How often the grants are checked again while it runs.
const GRANTS_EVERY: Duration = Duration::from_secs(2);

/// The runner's state in the core.
#[derive(Default)]
pub(crate) struct Runner {
    program: Mutex<Option<(PathBuf, Vec<String>)>>,
    /// Tasks this device's person asked to stop while they run.
    stop: Mutex<HashSet<String>>,
    /// The task running now.
    running: Mutex<Option<String>>,
    /// Whether tasks left Running by an earlier process were settled.
    settled: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Why a run was ended from outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Cancelled(CancelCause),
    TimedOut,
}

/// How a child ended.
#[derive(Debug)]
pub(crate) enum Exit {
    Exited(ExitStatus),
    Stopped(Stop),
    /// It couldn't be waited for.
    Lost,
}

/// What the child has used, from `/proc/<pid>` (Linux): CPU time
/// (`utime` + `stime`, in the fixed 100-per-second clock ticks `/proc`
/// reports) and its highest resident memory (`VmHWM`). `None` where
/// `/proc` can't be read.
fn measure(pid: u32) -> Option<(u64, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is in parentheses and may hold spaces.
    let after = &stat[stat.rfind(')')? + 1..];
    let fields: Vec<&str> = after.split_whitespace().collect();
    let ticks: u64 = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let peak_kb = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0);
    Some((ticks * 10, peak_kb))
}

/// Watches `child` until it ends, `max` passes, or `check` (asked about
/// every [`LOOK_EVERY`], with what it has used so far) says to stop it.
/// A stopped child is killed and waited for at once.
pub(crate) fn supervise(
    child: &mut Child,
    max: Duration,
    mut check: impl FnMut(&Usage) -> Option<Stop>,
) -> (Exit, Usage) {
    let began = Instant::now();
    let mut usage = Usage::default();
    let mut measured: Option<Instant> = None;
    loop {
        if measured.is_none_or(|at| at.elapsed() >= MEASURE_EVERY) {
            if let Some((cpu_ms, peak_kb)) = measure(child.id()) {
                usage.cpu_ms = usage.cpu_ms.max(cpu_ms);
                usage.peak_memory_kb = usage.peak_memory_kb.max(peak_kb);
            }
            measured = Some(Instant::now());
        }
        usage.wall_ms = began.elapsed().as_millis() as u64;
        match child.try_wait() {
            Ok(Some(status)) => return (Exit::Exited(status), usage),
            Ok(None) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = err;
                return (Exit::Lost, usage);
            }
        }
        let stop = if began.elapsed() >= max {
            Some(Stop::TimedOut)
        } else {
            check(&usage)
        };
        if let Some(stop) = stop {
            let _ = child.kill();
            let _ = child.wait();
            usage.wall_ms = began.elapsed().as_millis() as u64;
            return (Exit::Stopped(stop), usage);
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

/// The first input's blob, from its artifact.
fn input_hash(t: &Task) -> Option<Hash> {
    let first = t.body.inputs.first()?;
    let bytes: [u8; 32] = unhex(&first.hash)?.try_into().ok()?;
    Some(Hash::from_bytes(bytes))
}

impl RelayCore {
    /// Lets this device run approved Workshop tasks: `program` with
    /// `args`, then the work room's path (`relay work-child`). Without it,
    /// approved tasks wait.
    pub fn set_work_program(&self, program: PathBuf, args: Vec<String>) {
        *lock(&self.work_runner.program) = Some((program, args));
    }

    /// Runs the oldest approved task to its end, if there is one, and
    /// says whether it ran one. Blocks while it runs; `relay listen` calls
    /// it from a thread of its own. The first call also settles tasks an
    /// earlier process left Running.
    pub fn work_tick(&self) -> Result<bool, PoolError> {
        let Some((program, args)) = lock(&self.work_runner.program).clone() else {
            return Ok(false);
        };
        if !self.work_runner.settled.swap(true, Ordering::SeqCst) {
            self.settle_interrupted()?;
        }
        let next = self.peer_logs.store().read(|c| {
            Ok::<_, RelayError>(
                work_task::tasks(c, Role::Worker)?
                    .into_iter()
                    .filter(|t| t.state == TaskState::Queued)
                    .min_by_key(|t| t.changed_ms),
            )
        })?;
        let Some(t) = next else {
            return Ok(false);
        };
        *lock(&self.work_runner.running) = Some(t.id.clone());
        let ran = self.run(&t, &program, &args);
        *lock(&self.work_runner.running) = None;
        lock(&self.work_runner.stop).remove(&t.id);
        ran.map(|()| true)
    }

    /// This device's person stops task `id`: now, if it runs (the child is
    /// killed within a second); one not started yet ends Cancelled. Either
    /// way the requester is told: Cancelled (worker).
    pub fn work_stop(&self, id: &str) -> Result<TaskView, PoolError> {
        let t = self.worker_task(id)?;
        match t.state {
            TaskState::Running => {
                let ours = lock(&self.work_runner.running).as_deref() == Some(&t.id);
                if !ours {
                    return Err(PoolError::Task(
                        "it isn't running in this process: `relay listen` runs tasks".into(),
                    ));
                }
                lock(&self.work_runner.stop).insert(t.id.clone());
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let now = self.worker_task(&t.id)?;
                    if now.state.is_final() || Instant::now() > deadline {
                        return self.work_view(&now);
                    }
                    std::thread::sleep(LOOK_EVERY);
                }
            }
            TaskState::Receiving | TaskState::AwaitingApproval | TaskState::Queued => {
                let event = Event::Cancelled {
                    cause: CancelCause::Worker,
                };
                let t =
                    forge_runtime::block_on(self.worker_says(&t, event, crate::pool::unix_ms()))?;
                forge_runtime::block_on(self.let_go_of_inputs(&t.id));
                self.work_view(&t)
            }
            _ => Err(PoolError::Task(format!(
                "task {} has already ended ({:?})",
                t.id, t.state
            ))),
        }
    }

    /// Tasks left Running by a process that ended mid-run: Interrupted,
    /// and the requester told. Never run again by themselves.
    fn settle_interrupted(&self) -> Result<(), PoolError> {
        let left = self.peer_logs.store().read(|c| {
            Ok::<_, RelayError>(
                work_task::tasks(c, Role::Worker)?
                    .into_iter()
                    .filter(|t| t.state == TaskState::Running)
                    .collect::<Vec<_>>(),
            )
        })?;
        for t in left {
            forge_runtime::block_on(self.worker_says(
                &t,
                Event::Interrupted,
                crate::pool::unix_ms(),
            ))?;
            forge_runtime::block_on(self.let_go_of_inputs(&t.id));
        }
        Ok(())
    }

    fn work_room(&self, id: &str) -> PathBuf {
        self.work_dir.join("rooms").join(id)
    }

    /// One task, from Started to its result in the outbox.
    fn run(&self, t: &Task, program: &Path, args: &[String]) -> Result<(), PoolError> {
        let storage = |e: RelayError| PoolError::Storage(e.to_string());
        let t =
            forge_runtime::block_on(self.worker_says(t, Event::Started, crate::pool::unix_ms()))?;
        let room = self.work_room(&t.id);
        let prepared = self.prepare_room(&t, &room);
        let (outcome, outputs, usage) = match prepared {
            Err(failure) => (Outcome::Failed { failure }, Vec::new(), None),
            Ok(()) => {
                let (outcome, outputs, usage) = self.run_child(&t, program, args, &room);
                (outcome, outputs, Some(usage))
            }
        };
        let _ = std::fs::remove_dir_all(&room);
        let now = crate::pool::unix_ms();
        let (origin, id, to) = (t.origin.clone(), t.id.clone(), t.origin.clone());
        let event = Event::Finished { outcome };
        forge_runtime::block_on(self.rt.command("work-finished", move |state| {
            state.change_with(|r, c| {
                work_pool::worker_finishes(
                    r,
                    c.connection(),
                    &origin,
                    &id,
                    &event,
                    outputs,
                    usage,
                    now,
                )
            })
        }))
        .map_err(storage)?;
        self.try_now(&to);
        forge_runtime::block_on(self.let_go_of_inputs(&t.id));
        Ok(())
    }

    /// A fresh work room holding only the task's input, as `input`.
    fn prepare_room(&self, t: &Task, room: &Path) -> Result<(), Failure> {
        let unavailable = |_| Failure::InputUnavailable;
        let _ = std::fs::remove_dir_all(room);
        std::fs::create_dir_all(room).map_err(|e| Failure::WorkerFailed {
            detail: format!("no work room: {}", e.kind()),
        })?;
        let hash = input_hash(t).ok_or(Failure::InputUnavailable)?;
        let node = forge_runtime::block_on(self.node()).map_err(unavailable)?;
        let out = room.join(crate::inspect::INPUT);
        forge_runtime::block_on(crate::code::TOKIO.spawn(async move {
            node.store
                .blobs()
                .export(hash, out)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }))
        .map_err(|_| Failure::InputUnavailable)?
        .map_err(|_| Failure::InputUnavailable)
    }

    /// Starts the child in `room` and watches it to its end.
    fn run_child(
        &self,
        t: &Task,
        program: &Path,
        args: &[String],
        room: &Path,
    ) -> (Outcome, Vec<OutputFile>, Usage) {
        let max = Duration::from_secs(u64::from(t.body.limits.max_seconds.unwrap_or(0)));
        let started = Command::new(program)
            .args(args)
            .arg(room)
            .env_clear()
            .current_dir(room)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match started {
            Ok(child) => child,
            Err(_) => {
                let failure = Failure::WorkerUnavailable;
                return (Outcome::Failed { failure }, Vec::new(), Usage::default());
            }
        };
        let mut saved = Instant::now();
        let mut looked = Instant::now();
        let mut granted = Instant::now();
        let (exit, usage) = supervise(&mut child, max, |usage| {
            if lock(&self.work_runner.stop).contains(&t.id) {
                return Some(Stop::Cancelled(CancelCause::Worker));
            }
            if looked.elapsed() >= MEASURE_EVERY {
                looked = Instant::now();
                if self.cancel_asked(t) {
                    return Some(Stop::Cancelled(CancelCause::Requested));
                }
            }
            if granted.elapsed() >= GRANTS_EVERY {
                granted = Instant::now();
                if !self.work_still_allowed(&t.origin, &t.capability) {
                    return Some(Stop::Cancelled(CancelCause::Revoked));
                }
            }
            if saved.elapsed() >= SAVE_EVERY {
                saved = Instant::now();
                self.save_usage(t, *usage);
            }
            None
        });
        let (outcome, outputs) = match exit {
            Exit::Stopped(Stop::Cancelled(cause)) => (Outcome::Cancelled { cause }, Vec::new()),
            Exit::Stopped(Stop::TimedOut) => (
                Outcome::Failed {
                    failure: Failure::TimedOut,
                },
                Vec::new(),
            ),
            Exit::Lost => (
                Outcome::Failed {
                    failure: Failure::WorkerFailed {
                        detail: "the worker process was lost".into(),
                    },
                },
                Vec::new(),
            ),
            Exit::Exited(status) if !status.success() => (
                Outcome::Failed {
                    failure: Failure::WorkerFailed {
                        detail: format!("the worker process ended with {status}"),
                    },
                },
                Vec::new(),
            ),
            Exit::Exited(_) => self.collect(t, room),
        };
        (outcome, outputs, usage)
    }

    /// The report a finished child left in its room.
    fn collect(&self, t: &Task, room: &Path) -> (Outcome, Vec<OutputFile>) {
        let failed = |failure| (Outcome::Failed { failure }, Vec::new());
        let most = crate::workshop::find(&t.capability).map_or(0, |d| d.outputs.max_bytes);
        let path = room.join(crate::inspect::REPORT);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > most => return failed(Failure::TooLarge),
            Ok(_) => {}
            Err(_) => {
                return failed(Failure::WorkerFailed {
                    detail: "the worker left no report".into(),
                })
            }
        }
        match std::fs::read(&path) {
            Ok(bytes) => (
                Outcome::Completed,
                vec![OutputFile::new(crate::inspect::REPORT, "report", bytes)],
            ),
            Err(_) => failed(Failure::WorkerFailed {
                detail: "the worker's report couldn't be read".into(),
            }),
        }
    }

    /// Whether the requester asked to stop the current attempt.
    fn cancel_asked(&self, t: &Task) -> bool {
        self.peer_logs
            .store()
            .read(|c| work_task::journal(c, &t.origin, &t.id))
            .map(|rows| {
                rows.iter()
                    .any(|e| e.attempt == t.attempt && e.event == Event::CancelRequested)
            })
            .unwrap_or(false)
    }

    /// Saves what the run has used so far with its task.
    fn save_usage(&self, t: &Task, usage: Usage) {
        let saved = self.peer_logs.store().write(|c| {
            let Some(mut now) = work_task::task(c, &t.origin, &t.id)? else {
                return Ok(());
            };
            if now.state == TaskState::Running {
                now.body.usage = Some(usage);
                work_task::put(c, &now)?;
            }
            Ok(())
        });
        if let Err(err) = saved {
            forge_runtime::logging::warn!("relay couldn't save a task's usage: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeper() -> Child {
        Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn a_stop_kills_the_child_at_once() {
        let mut child = sleeper();
        let began = Instant::now();
        let (exit, usage) = supervise(&mut child, Duration::from_secs(30), |u| {
            (u.wall_ms >= 200).then_some(Stop::Cancelled(CancelCause::Worker))
        });
        assert!(matches!(
            exit,
            Exit::Stopped(Stop::Cancelled(CancelCause::Worker))
        ));
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "{:?}",
            began.elapsed()
        );
        assert!(usage.wall_ms >= 200);
        // Gone: waited for, not left a zombie.
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn a_child_past_its_time_is_stopped() {
        let mut child = sleeper();
        let (exit, usage) = supervise(&mut child, Duration::from_millis(300), |_| None);
        assert!(matches!(exit, Exit::Stopped(Stop::TimedOut)));
        assert!(usage.wall_ms >= 300 && usage.wall_ms < 2000, "{usage:?}");
    }

    #[test]
    fn a_finished_child_is_measured() {
        // Busy for a moment, so it has CPU time to measure.
        let mut child = Command::new("/bin/sh")
            .args(["-c", "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done"])
            .spawn()
            .unwrap();
        let (exit, usage) = supervise(&mut child, Duration::from_secs(60), |_| None);
        assert!(matches!(exit, Exit::Exited(s) if s.success()));
        assert!(usage.peak_memory_kb > 0, "{usage:?}");
    }

    #[test]
    fn proc_stat_is_read_past_a_name_with_spaces() {
        assert!(measure(std::process::id()).is_some_and(|(_, kb)| kb > 0));
        assert!(measure(u32::MAX).is_none());
    }
}
