//! First milestone, PR 4 (docs/relay-workshop-first-milestone.md): the
//! worker runs an approved task in a child process of its own, measures
//! what it uses, and sends the report back through the outbox; the
//! requester checks it and keeps it. Stops take effect within a second,
//! whoever asks. Two Relay devices on one machine, over localhost.
//!
//! The child here is this test program itself, running only the
//! `work_child` test below with the work room as its last argument: the
//! same `relay_core::inspect::child` that `relay work-child ROOM` runs.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_core::pool::{Roles, Side};
use relay_core::work_task::{CancelCause, Role, TaskState};
use relay_core::{NearbyDevice, RelayCore, TaskView};
use sha2::Digest;

/// The child: does nothing unless started by the worker, with a work room
/// (a folder holding `input`) as its last argument.
#[test]
fn work_child() {
    let Some(room) = std::env::args().next_back().map(PathBuf::from) else {
        return;
    };
    if room.join(relay_core::inspect::INPUT).is_file() {
        relay_core::inspect::child(&room).unwrap();
    }
}

fn child_program() -> (PathBuf, Vec<String>) {
    (
        std::env::current_exe().unwrap(),
        vec!["--exact".into(), "work_child".into(), "--quiet".into()],
    )
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    forge_runtime::block_on(future)
}

fn device(dir: &Path, name: &str) -> Arc<RelayCore> {
    let core = RelayCore::with_default_servers(
        dir.join(name).to_string_lossy().into_owned(),
        name.into(),
        relay_core::RelayServers::default(),
    )
    .unwrap();
    core.set_pool_keys(&keys(dir, name));
    core
}

fn keys(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}-authority"))
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn id(core: &RelayCore) -> String {
    block_on(core.device_service()).unwrap().endpoint_id
}

fn address(core: &RelayCore) -> String {
    format!(
        "127.0.0.1:{}",
        block_on(core.device_service()).unwrap().port
    )
}

fn sees(core: &RelayCore, other: &RelayCore) {
    core.devices_nearby(vec![NearbyDevice {
        endpoint_id: id(other),
        addresses: vec![address(other)],
    }]);
}

fn task(core: &RelayCore, role: Role, task: &str) -> Option<TaskView> {
    core.work_status()
        .unwrap()
        .into_iter()
        .find(|t| t.role == role && t.id == task)
}

fn state(core: &RelayCore, role: Role, id: &str) -> Option<TaskState> {
    task(core, role, id).map(|t| t.state)
}

/// A laptop (the authority, may ask) and a worker (may donate), both
/// granted `file.inspect` for the `files` class, each holding the other's
/// grants.
fn pool(dir: &Path) -> (Arc<RelayCore>, Arc<RelayCore>) {
    let laptop = device(dir, "laptop");
    let worker = device(dir, "worker");
    let laptop_keys = keys(dir, "laptop");
    laptop.pool_create(&laptop_keys).unwrap();
    let ask = Roles {
        request: true,
        donate: false,
    };
    let give = Roles {
        request: false,
        donate: true,
    };
    laptop
        .pool_admit(&laptop_keys, &id(&laptop), "Laptop", ask)
        .unwrap();
    let invite = block_on(laptop.pool_invite(&laptop_keys, "Worker", give)).unwrap();
    block_on(worker.pool_join(
        &invite.authority_device,
        &invite.code,
        vec![address(&laptop)],
    ))
    .unwrap();
    sees(&laptop, &worker);
    sees(&worker, &laptop);
    for (who, side) in [(id(&worker), Side::Donate), (id(&laptop), Side::Request)] {
        laptop
            .pool_grant(&laptop_keys, &who, "file.inspect", side, "files")
            .unwrap();
    }
    block_on(laptop.pool_sync()).unwrap();
    eventually("both grants on the worker", || {
        worker
            .pool_show(&keys(dir, "worker"))
            .unwrap()
            .is_some_and(|p| p.members.iter().filter(|m| !m.grants.is_empty()).count() == 2)
    });
    (laptop, worker)
}

/// Submits `input` from the laptop and approves it on the worker.
fn approved(laptop: &RelayCore, worker: &RelayCore, input: &Path) -> String {
    let id = block_on(laptop.work_submit(&id(worker), "file.inspect", input)).unwrap();
    eventually("the task waiting on the worker", || {
        state(worker, Role::Worker, &id) == Some(TaskState::AwaitingApproval)
    });
    block_on(worker.work_approve(&id)).unwrap();
    id
}

#[test]
fn an_approved_task_runs_and_its_report_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let (laptop, worker) = pool(dir.path());
    let input = dir.path().join("input.txt");
    let text = "one\ntwo\nthree\n".repeat(1000);
    std::fs::write(&input, &text).unwrap();
    let task_id = approved(&laptop, &worker, &input);

    // Nothing runs a task on a device that hasn't said how.
    assert!(!worker.work_tick().unwrap());
    assert_eq!(
        state(&worker, Role::Worker, &task_id),
        Some(TaskState::Queued)
    );
    let (program, args) = child_program();
    worker.set_work_program(program, args);
    assert!(worker.work_tick().unwrap(), "it ran the task");
    assert!(!worker.work_tick().unwrap(), "and only once");

    let done = task(&worker, Role::Worker, &task_id).unwrap();
    assert_eq!(done.state, TaskState::Completed, "{:?}", done.failure);
    assert!(done.usage.is_some_and(|u| u.wall_ms > 0));
    assert_eq!(done.outputs.len(), 1);
    eventually("Completed on the laptop", || {
        state(&laptop, Role::Requester, &task_id) == Some(TaskState::Completed)
    });
    let got = task(&laptop, Role::Requester, &task_id).unwrap();
    assert_eq!(got.outputs, done.outputs);
    let report: relay_core::inspect::Report = serde_json::from_slice(
        &std::fs::read(Path::new(&got.result_folder.unwrap()).join("report.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(report.size, text.len() as u64);
    assert_eq!(report.kind, "text");
    assert_eq!(report.lines, Some(3000));
    assert_eq!(
        report.sha256,
        sha2::Sha256::digest(text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    // The work room is gone; the worker keeps no copy of the input.
    assert!(!dir.path().join("worker/work/rooms").join(&task_id).exists());
}

/// Runs the worker's next task on a thread of its own, with a child that
/// sleeps until it is stopped.
fn run_sleeper(worker: &Arc<RelayCore>) -> std::thread::JoinHandle<bool> {
    worker.set_work_program(
        "/bin/sh".into(),
        vec!["-c".into(), "sleep 60".into(), "sh".into()],
    );
    let runner = Arc::clone(worker);
    std::thread::spawn(move || runner.work_tick().unwrap())
}

#[test]
fn a_running_task_stops_within_a_second_whoever_asks() {
    let dir = tempfile::tempdir().unwrap();
    let (laptop, worker) = pool(dir.path());
    let input = dir.path().join("input.txt");
    std::fs::write(&input, "x\n").unwrap();

    // The worker's person stops it.
    let first = approved(&laptop, &worker, &input);
    let run = run_sleeper(&worker);
    eventually("Running on both", || {
        state(&worker, Role::Worker, &first) == Some(TaskState::Running)
            && state(&laptop, Role::Requester, &first) == Some(TaskState::Running)
    });
    eventually("its usage saved", || {
        task(&worker, Role::Worker, &first).is_some_and(|t| t.usage.is_some())
    });
    let asked = Instant::now();
    let stopped = worker.work_stop(&first[..8]).unwrap();
    assert!(
        asked.elapsed() < Duration::from_secs(1),
        "{:?}",
        asked.elapsed()
    );
    assert_eq!(stopped.state, TaskState::Cancelled);
    assert!(run.join().unwrap());
    eventually("Cancelled (worker) on the laptop", || {
        task(&laptop, Role::Requester, &first)
            .is_some_and(|t| t.cancelled == Some(CancelCause::Worker))
    });
    assert!(worker.work_stop(&first).is_err(), "it has already ended");

    // The requester asks.
    let second = approved(&laptop, &worker, &input);
    let run = run_sleeper(&worker);
    eventually("the second Running", || {
        state(&worker, Role::Worker, &second) == Some(TaskState::Running)
    });
    block_on(laptop.work_cancel(&second)).unwrap();
    eventually("Cancelled (requested) on both", || {
        task(&worker, Role::Worker, &second)
            .is_some_and(|t| t.cancelled == Some(CancelCause::Requested))
            && state(&laptop, Role::Requester, &second) == Some(TaskState::Cancelled)
    });
    assert!(run.join().unwrap());

    // Its grant goes: the authority revokes the laptop's request grant by
    // suspending it, and the worker stops the run when it next checks.
    let third = approved(&laptop, &worker, &input);
    let run = run_sleeper(&worker);
    eventually("the third Running", || {
        state(&worker, Role::Worker, &third) == Some(TaskState::Running)
    });
    laptop
        .pool_set_standing(
            &keys(dir.path(), "laptop"),
            &id(&laptop),
            relay_core::pool::Status::Suspended,
        )
        .unwrap();
    block_on(laptop.pool_sync()).unwrap();
    eventually("Cancelled (revoked) on the worker", || {
        task(&worker, Role::Worker, &third)
            .is_some_and(|t| t.cancelled == Some(CancelCause::Revoked))
    });
    assert!(run.join().unwrap());
}

/// A task stopped before it runs is never started.
#[test]
fn a_queued_task_stopped_by_the_worker_never_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (laptop, worker) = pool(dir.path());
    let input = dir.path().join("input.txt");
    std::fs::write(&input, "x\n").unwrap();
    let id = approved(&laptop, &worker, &input);
    let stopped = worker.work_stop(&id).unwrap();
    assert_eq!(stopped.cancelled, Some(CancelCause::Worker));
    let (program, args) = child_program();
    worker.set_work_program(program, args);
    assert!(!worker.work_tick().unwrap());
    eventually("Cancelled on the laptop", || {
        state(&laptop, Role::Requester, &id) == Some(TaskState::Cancelled)
    });
}
