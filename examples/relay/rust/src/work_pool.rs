//! Workshop tasks through the compute pool (first milestone PR 2;
//! docs/relay-workshop-first-milestone.md): a member asks another member
//! to do a task, the worker's person approves or declines it, and each
//! side keeps W2's record and journal of it ([`crate::work_task`]).
//!
//! Three items travel through the outbox on `relay/device/1`:
//!
//! - `WorkSubmit`, requester to worker: the task and its one input. On
//!   arrival the worker checks the pool's grants (`request` for the
//!   sender, `donate` here, for the same workload class) **before
//!   anything is fetched**, writes its receipt, then fetches the input
//!   (a BLAKE3-verified blob, held for the task, never saved to the
//!   received folder) and waits for its person. A submission already
//!   recorded is answered from the record and fetches nothing.
//! - `WorkCancel`, requester to worker: stop it.
//! - `WorkResult`, worker to requester: where the task is now (queued,
//!   declined, cancelled, failed).
//!
//! Nothing runs yet: an approved task waits in Queued for the worker,
//! which comes in PR 4. There is no automatic approval.

use std::path::Path;

use forge_storage::rusqlite::Connection;
use iroh_blobs::HashAndFormat;

use crate::hex::{hex, unhex};
use crate::model::RelayError;
use crate::node::Node;
use crate::outbox::{Payload, SavedDelivery};
use crate::pool::{self, load, save, unix_ms, Pool, PoolError, Side};
use crate::work_task::{
    self, Artifact, AskedLimits, CancelCause, Event, Failure, Role, Task, TaskBody, TaskState,
};
use crate::RelayCore;

/// A task as it arrives on the worker, from `WorkSubmit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Submission {
    pub id: String,
    pub attempt: u32,
    pub capability: String,
    pub version: u16,
    pub inputs: Vec<Artifact>,
    pub max_seconds: Option<u32>,
}

/// What the worker does with a submission that passed its checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrived {
    /// New, or cut off before its inputs came: fetch them.
    Fetch,
    /// Recorded already: answered from the record, nothing fetched.
    Answered,
}

/// The worker's word on a task, from `WorkResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkerWord {
    pub id: String,
    pub attempt: u32,
    pub state: TaskState,
    pub failure: Option<Failure>,
    pub cancelled: Option<CancelCause>,
}

/// How the outbox ended a Workshop item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// The other device said Done.
    Delivered,
    /// The other device refused it, in these words.
    Refused(String),
    /// The outbox gave up without an answer.
    GaveUp,
}

/// One task as this device's person sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskView {
    pub id: String,
    pub role: Role,
    /// The other device's endpoint id.
    pub peer: String,
    /// Its member name in the pool, or a short id.
    pub peer_name: String,
    pub capability: String,
    /// The workload class the requester's grant is for, when known here.
    pub workload: Option<String>,
    pub attempt: u32,
    pub state: TaskState,
    /// Its inputs' sizes together.
    pub input_bytes: u64,
    pub max_seconds: Option<u32>,
    pub failure: Option<Failure>,
    pub cancelled: Option<CancelCause>,
    /// Why the worker refused it on arrival (requester only).
    pub note: Option<String>,
    /// Whether the requester asked for it to stop.
    pub cancel_requested: bool,
    pub created_ms: i64,
    pub changed_ms: i64,
}

/// What a task's tag in the blob store is called: its inputs are kept
/// there, on both sides, for as long as the task may need them.
const INPUT_TAG: &str = "relay/work/task/";

fn input_tag(id: &str, content: &HashAndFormat) -> String {
    format!("{INPUT_TAG}{id}/{}", content.hash)
}

/// Keeps a task's input in the store while it arrives and after.
pub(crate) async fn hold_input(
    node: &Node,
    id: &str,
    content: HashAndFormat,
) -> Result<(), RelayError> {
    node.store
        .tags()
        .set(input_tag(id, &content), content)
        .await
        .map_err(crate::node::file_error)?;
    Ok(())
}

/// Lets go of a task's inputs: the store's copy goes at its next clean-up.
pub(crate) async fn release_inputs(node: &Node, id: &str) {
    if let Err(err) = node
        .store
        .tags()
        .delete_prefix(format!("{INPUT_TAG}{id}/"))
        .await
    {
        forge_runtime::logging::warn!("relay couldn't let go of a task's inputs: {err}");
    }
}

/// The `relay/device/1` item for a Workshop payload.
pub(crate) fn outgoing(payload: &Payload) -> Option<crate::device::Outgoing> {
    use crate::device::{DeviceMsg, Outgoing};
    let id_bytes = |id: &str| -> Option<[u8; 16]> { unhex(id)?.try_into().ok() };
    match payload {
        Payload::WorkSubmit {
            id,
            attempt,
            capability,
            version,
            inputs,
            max_seconds,
        } => {
            let hashes = inputs
                .iter()
                .map(|a| {
                    let bytes: [u8; 32] = unhex(&a.hash)?.try_into().ok()?;
                    Some(iroh_blobs::Hash::from_bytes(bytes))
                })
                .collect::<Option<std::collections::HashSet<_>>>()?;
            let first = inputs.first()?;
            let offer = crate::code_send::Offer {
                hash: *hashes.iter().next()?,
                collection: false,
                size: first.size,
                name: first.name.clone(),
                hashes,
            };
            let msg = DeviceMsg::WorkSubmit {
                id: id_bytes(id)?,
                attempt: *attempt,
                capability: capability.clone(),
                version: *version,
                inputs: inputs.clone(),
                max_seconds: *max_seconds,
            };
            Some(Outgoing::Work(msg, offer))
        }
        Payload::WorkCancel { id, attempt } => Some(Outgoing::Pool(DeviceMsg::WorkCancel {
            id: id_bytes(id)?,
            attempt: *attempt,
        })),
        Payload::WorkResult {
            id,
            attempt,
            state,
            failure,
            cancelled,
        } => Some(Outgoing::Pool(DeviceMsg::WorkResult {
            id: id_bytes(id)?,
            attempt: *attempt,
            state: *state,
            failure: failure.clone(),
            cancelled: *cancelled,
        })),
        _ => None,
    }
}

/// The requester's journal hears how its submission's delivery ended, in
/// the transaction that ends it: Done is `Delivered`; a refusal is the
/// worker declining it on arrival; giving up is `OutcomeUnknown` (only
/// the worker's later word moves it on).
pub(crate) fn delivery_ended(
    c: &Connection,
    d: &SavedDelivery,
    end: &Ended,
) -> Result<(), RelayError> {
    let Payload::WorkSubmit { id, attempt, .. } = &d.payload else {
        return Ok(());
    };
    let Some(mut t) = find(c, Role::Requester, id)? else {
        return Ok(());
    };
    if t.attempt != *attempt || t.peer != d.to {
        return Ok(());
    }
    let now = unix_ms();
    let event = match end {
        Ended::Delivered => Event::Delivered,
        Ended::Refused(_) => Event::Seen {
            state: TaskState::Declined,
        },
        Ended::GaveUp => Event::OutcomeUnknown,
    };
    // A task already past this (its result came first, or it was
    // cancelled here) keeps what it has.
    if t.clone().apply(&event, now).is_err() {
        return Ok(());
    }
    t = work_task::record(c, &t.origin, &t.id, &event, now)?;
    if let Ended::Refused(reason) = end {
        t.body.failure = Some(Failure::NotAllowed);
        t.body.note = Some(shown(reason));
        work_task::put(c, &t)?;
    }
    Ok(())
}

/// Words from another device made safe to show: no control or
/// direction-changing characters, at most 200 characters.
fn shown(text: &str) -> String {
    let clean = crate::device::clean_offered_name(&text.replace(['/', '\\'], " "), "refused");
    // cut: another device's words, shown in a status line.
    clean.chars().take(200).collect()
}

/// The task with this id (or a unique start of it, at least 6
/// characters) on `role`'s side.
fn find(c: &Connection, role: Role, id: &str) -> Result<Option<Task>, RelayError> {
    if id.len() < 6 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let found: Vec<Task> = work_task::tasks(c, role)?
        .into_iter()
        .filter(|t| t.id.starts_with(&id.to_ascii_lowercase()))
        .collect();
    Ok(match found.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    })
}

fn workload_of(pool: &Pool, requester: &str, capability: &str) -> Option<String> {
    let subject = pool::device_bytes(requester).ok()?;
    pool.grants
        .iter()
        .find(|(g, _)| {
            g.subject == subject && g.capability == capability && g.scope.side == Side::Request
        })
        .map(|(g, _)| g.scope.workload.clone())
}

fn name_in(pool: Option<&Pool>, device: &str) -> String {
    let named = pool.and_then(|pool| {
        let member = pool::device_bytes(device).ok()?;
        pool.memberships
            .iter()
            .find(|(m, _)| m.member == member)
            .map(|(m, _)| m.display_name.clone())
    });
    // cut: an endpoint id, shortened for people; the whole id is shown too.
    named.unwrap_or_else(|| device.chars().take(10).collect())
}

fn cancel_requested(c: &Connection, t: &Task) -> Result<bool, RelayError> {
    Ok(work_task::journal(c, &t.origin, &t.id)?
        .iter()
        .any(|e| e.attempt == t.attempt && e.event == Event::CancelRequested))
}

fn view(c: &Connection, pool: Option<&Pool>, t: &Task) -> Result<TaskView, RelayError> {
    let requester = match t.role {
        Role::Requester => &t.origin,
        Role::Worker => &t.peer,
    };
    Ok(TaskView {
        id: t.id.clone(),
        role: t.role,
        peer: t.peer.clone(),
        peer_name: name_in(pool, &t.peer),
        capability: t.capability.clone(),
        workload: pool.and_then(|p| workload_of(p, requester, &t.capability)),
        attempt: t.attempt,
        state: t.state,
        input_bytes: t.body.inputs.iter().map(|a| a.size).sum(),
        max_seconds: t.body.limits.max_seconds,
        failure: t.body.failure.clone(),
        cancelled: t.body.cancelled,
        note: t.body.note.clone(),
        cancel_requested: cancel_requested(c, t)?,
        created_ms: t.created_ms,
        changed_ms: t.changed_ms,
    })
}

fn task_error(err: RelayError) -> PoolError {
    PoolError::Task(err.to_string())
}

/// The workload class `requester` may ask `worker` for `capability`
/// under now, and its limits: the requester's `request` grant, and the
/// worker's `donate` grant for the same class. Fails closed, as
/// [`Pool::authorised`] does.
fn allowed(
    pool: &mut Pool,
    requester: &[u8; 32],
    worker: &[u8; 32],
    capability: &str,
    now: i64,
) -> Result<pool::WorkloadClass, PoolError> {
    let asks = pool.authorised(requester, capability, Side::Request, None, now)?;
    pool.authorised(
        worker,
        capability,
        Side::Donate,
        Some(&asks.scope.workload),
        now,
    )
    .map_err(|e| PoolError::Refused(format!("the worker can't take it: {e}")))?;
    let mut class = pool
        .policy
        .as_ref()
        .and_then(|(p, _)| {
            p.workload_classes
                .iter()
                .find(|w| w.name == asks.scope.workload)
                .cloned()
        })
        .ok_or_else(|| PoolError::UnknownWorkload(asks.scope.workload.clone()))?;
    if let Some(most) = asks.scope.max_input_bytes {
        class.max_input_bytes = class.max_input_bytes.min(most);
    }
    if let Some(most) = asks.scope.max_seconds {
        class.max_seconds = class.max_seconds.min(most);
    }
    Ok(class)
}

/// The requester's side.
impl RelayCore {
    /// Asks pool member `worker` to run `capability` on `file`. Checked
    /// here first (this device's `request` grant, the worker's `donate`
    /// grant, the sizes), so a task that would be refused never leaves.
    /// The file is copied into Relay's store, so the task can wait in the
    /// outbox. Returns the task id.
    pub async fn work_submit(
        &self,
        worker: &str,
        capability: &str,
        file: &Path,
    ) -> Result<String, PoolError> {
        let storage = |e: RelayError| PoolError::Storage(e.to_string());
        let descriptor = crate::workshop::find(capability)
            .ok_or_else(|| PoolError::BadCapability(capability.to_string()))?;
        let size = match std::fs::metadata(file) {
            Ok(meta) if meta.is_file() => meta.len(),
            _ => {
                return Err(PoolError::BadInput(format!(
                    "there is no file at {}",
                    file.display()
                )))
            }
        };
        if size > descriptor.inputs.max_bytes {
            return Err(PoolError::BadInput(format!(
                "{capability} takes at most {} MB",
                descriptor.inputs.max_bytes / 1_000_000
            )));
        }
        let worker_bytes = pool::device_bytes(worker)?;
        let node = self.node().await.map_err(storage)?;
        let me = node.id().to_string();
        let me_bytes = *node.id().as_bytes();
        if me == worker {
            return Err(PoolError::Refused("a task goes to another device".into()));
        }
        let now = unix_ms();
        let class = self.pool_write(|c| {
            let mut pool = load(c)?.ok_or(PoolError::NoNetwork)?;
            let class = allowed(&mut pool, &me_bytes, &worker_bytes, capability, now)?;
            save(c, &pool)?;
            Ok(class)
        })?;
        if size > class.max_input_bytes {
            return Err(PoolError::BadInput(format!(
                "the workload class {} takes inputs of at most {} MB",
                class.name,
                class.max_input_bytes / 1_000_000
            )));
        }
        let name = crate::device::clean_offered_name(
            &file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            "input",
        );
        let body = TaskBody {
            limits: AskedLimits {
                max_seconds: Some(class.max_seconds.min(descriptor.limits.max_seconds)),
            },
            ..TaskBody::default()
        };
        let mut task = Task::draft(&me, worker, capability, descriptor.version, body, now);
        let id = task.id.clone();
        let (path, held_node, held_id) = (file.to_path_buf(), node.clone(), id.clone());
        let offer = crate::code::TOKIO
            .spawn(async move {
                let (offer, _tags) =
                    crate::code_send::prepare(&[path], name, &held_node, true).await?;
                hold_input(&held_node, &held_id, HashAndFormat::raw(offer.hash)).await?;
                Ok::<_, RelayError>(offer)
            })
            .await
            .unwrap_or_else(|e| Err(crate::code::connection(e)))
            .map_err(storage)?;
        task.body.inputs = vec![Artifact {
            hash: hex(offer.hash.as_bytes()),
            name: offer.name.clone(),
            size: offer.size,
            kind: "file".into(),
        }];
        let to = worker.to_string();
        let payload = Payload::WorkSubmit {
            id: id.clone(),
            attempt: task.attempt,
            capability: capability.to_string(),
            version: task.version,
            inputs: task.body.inputs.clone(),
            max_seconds: task.body.limits.max_seconds,
        };
        // The task, its first journal row and the outbox item: one
        // transaction.
        let queued = self
            .rt
            .command("work-submit", move |state| {
                state.change_with(|r, c| {
                    let c = c.connection();
                    work_task::create(c, &task)?;
                    work_task::record(c, &task.origin, &task.id, &Event::Submitted, now)?;
                    r.queue_message(&crate::outbox::new_id(), &to, payload, now);
                    Ok(())
                })
            })
            .await;
        if let Err(err) = queued {
            let held_id = id.clone();
            let _ = crate::code::TOKIO
                .spawn(async move { release_inputs(&node, &held_id).await })
                .await;
            return Err(storage(err));
        }
        self.try_now(worker);
        Ok(id)
    }

    /// Asks the worker to stop this device's task `id`. It ends Cancelled
    /// once the worker says so.
    pub async fn work_cancel(&self, id: &str) -> Result<TaskView, PoolError> {
        let id = id.to_string();
        let now = unix_ms();
        let (t, to) = self
            .rt
            .command("work-cancel", move |state| {
                state.change_with(|r, c| {
                    let c = c.connection();
                    let t = find(c, Role::Requester, &id)?.ok_or(RelayError::Declined {
                        reason: format!("no task {id} asked for here"),
                    })?;
                    let t = work_task::record(c, &t.origin, &t.id, &Event::CancelRequested, now)?;
                    let payload = Payload::WorkCancel {
                        id: t.id.clone(),
                        attempt: t.attempt,
                    };
                    r.queue_message(&crate::outbox::new_id(), &t.peer, payload, now);
                    Ok((t.clone(), t.peer))
                })
            })
            .await
            .map_err(task_error)?;
        self.try_now(&to);
        self.work_view(&t)
    }

    fn work_view(&self, t: &Task) -> Result<TaskView, PoolError> {
        let pool = self.peer_logs.store().read(load)?;
        Ok(self.peer_logs.store().read(|c| view(c, pool.as_ref(), t))?)
    }

    /// Every task on this device, asked for and taken, oldest first.
    pub fn work_status(&self) -> Result<Vec<TaskView>, PoolError> {
        let pool = self.peer_logs.store().read(load)?;
        Ok(self.peer_logs.store().read(|c| {
            let mut all = work_task::tasks(c, Role::Requester)?;
            all.extend(
                work_task::tasks(c, Role::Worker)?
                    .into_iter()
                    .filter(|t| t.state != TaskState::NotKnown),
            );
            all.sort_by_key(|t| t.created_ms);
            all.iter()
                .map(|t| view(c, pool.as_ref(), t))
                .collect::<Result<Vec<_>, RelayError>>()
        })?)
    }
}

/// The worker's side.
impl RelayCore {
    /// The tasks waiting for this device's person, oldest first.
    pub fn work_pending(&self) -> Result<Vec<TaskView>, PoolError> {
        Ok(self
            .work_status()?
            .into_iter()
            .filter(|t| t.role == Role::Worker && t.state == TaskState::AwaitingApproval)
            .collect())
    }

    /// Says yes to task `id`: checked against the pool again (a grant may
    /// have gone while it waited), then Queued, and the requester told.
    /// Nothing runs it yet (PR 4).
    pub async fn work_approve(&self, id: &str) -> Result<TaskView, PoolError> {
        let me = self.my_bytes().await?;
        let now = unix_ms();
        let t = self.worker_task(id)?;
        if t.state != TaskState::AwaitingApproval {
            return Err(PoolError::Task(format!(
                "task {} is {:?}, not waiting for approval",
                t.id, t.state
            )));
        }
        let requester = pool::device_bytes(&t.origin)?;
        let still = self.pool_write(|c| {
            let mut pool = load(c)?.ok_or(PoolError::NoNetwork)?;
            let class = allowed(&mut pool, &requester, &me, &t.capability, now);
            save(c, &pool)?;
            Ok(class)
        })?;
        let event = match still {
            Ok(_) => Event::Approved,
            Err(_) => Event::Declined {
                failure: Some(Failure::NotAllowed),
            },
        };
        let t = self.worker_says(&t, event, now).await?;
        if t.state != TaskState::Queued {
            self.let_go_of_inputs(&t.id).await;
            return Err(PoolError::Refused(
                "its grants have gone since it arrived: declined".into(),
            ));
        }
        self.work_view(&t)
    }

    /// Says no to task `id`; the requester is told, and its input goes.
    pub async fn work_decline(&self, id: &str) -> Result<TaskView, PoolError> {
        let t = self.worker_task(id)?;
        let t = self
            .worker_says(&t, Event::Declined { failure: None }, unix_ms())
            .await?;
        self.let_go_of_inputs(&t.id).await;
        self.work_view(&t)
    }

    async fn my_bytes(&self) -> Result<[u8; 32], PoolError> {
        let node = self
            .node()
            .await
            .map_err(|e| PoolError::Storage(e.to_string()))?;
        Ok(*node.id().as_bytes())
    }

    fn worker_task(&self, id: &str) -> Result<Task, PoolError> {
        self.peer_logs
            .store()
            .read(|c| find(c, Role::Worker, id))?
            .ok_or_else(|| PoolError::NoTask(id.to_string()))
    }

    /// Records `event` on the worker's task and queues the requester's
    /// `WorkResult`, in one transaction.
    async fn worker_says(&self, t: &Task, event: Event, now: i64) -> Result<Task, PoolError> {
        let (origin, id) = (t.origin.clone(), t.id.clone());
        let to = t.origin.clone();
        let t = self
            .rt
            .command("work-answer", move |state| {
                state.change_with(|r, c| {
                    worker_records(r, c.connection(), &origin, &id, &event, now)
                })
            })
            .await
            .map_err(task_error)?;
        self.try_now(&to);
        Ok(t)
    }

    async fn let_go_of_inputs(&self, id: &str) {
        let Ok(node) = self.node().await else {
            return;
        };
        let id = id.to_string();
        let _ = crate::code::TOKIO
            .spawn(async move { release_inputs(&node, &id).await })
            .await;
    }
}

/// Records `event` on a worker's task, and queues its `WorkResult` to the
/// requester: the caller's transaction holds both.
fn worker_records(
    r: &mut crate::record::Record,
    c: &Connection,
    origin: &str,
    id: &str,
    event: &Event,
    now: i64,
) -> Result<Task, RelayError> {
    let t = work_task::record(c, origin, id, event, now)?;
    let payload = Payload::WorkResult {
        id: t.id.clone(),
        attempt: t.attempt,
        state: t.state,
        failure: t.body.failure.clone(),
        cancelled: t.body.cancelled,
    };
    r.queue_message(&crate::outbox::new_id(), &t.origin, payload, now);
    if t.state.is_final() {
        work_task::record(c, origin, id, &Event::ResultQueued, now)
    } else {
        Ok(t)
    }
}

/// What arrives over `relay/device/1` (the listening side).
impl RelayCore {
    /// A submission from `from`: the pool's grants and the task's shape
    /// are checked before anything is fetched, then its receipt written
    /// (W2's journal, rule 1 and 2).
    pub(crate) fn work_arrive(&self, from: &str, s: Submission) -> Result<Arrived, PoolError> {
        let descriptor = crate::workshop::find(&s.capability)
            .ok_or_else(|| PoolError::BadCapability(s.capability.clone()))?;
        if descriptor.version != s.version {
            return Err(PoolError::Refused(format!(
                "this device runs {} version {}",
                s.capability, descriptor.version
            )));
        }
        let count = s.inputs.len();
        if count < usize::from(descriptor.inputs.min) || count > usize::from(descriptor.inputs.max)
        {
            return Err(PoolError::BadInput("the wrong number of inputs".into()));
        }
        if s.inputs.iter().any(|a| {
            a.size > descriptor.inputs.max_bytes || unhex(&a.hash).is_none_or(|h| h.len() != 32)
        }) {
            return Err(PoolError::BadInput(
                "an input is too large or unnamed".into(),
            ));
        }
        let requester = pool::device_bytes(from)?;
        let me = self
            .my_endpoint()
            .ok_or_else(|| PoolError::Storage("Relay isn't listening".into()))?;
        let me = pool::device_bytes(&me)?;
        let now = unix_ms();
        self.pool_write(|c| {
            let mut pool = load(c)?.ok_or(PoolError::NoNetwork)?;
            let class = allowed(&mut pool, &requester, &me, &s.capability, now)?;
            save(c, &pool)?;
            let bytes: u64 = s.inputs.iter().map(|a| a.size).sum();
            if bytes > class.max_input_bytes {
                return Err(PoolError::BadInput(format!(
                    "the workload class {} takes inputs of at most {} MB",
                    class.name,
                    class.max_input_bytes / 1_000_000
                )));
            }
            let body = TaskBody {
                inputs: s.inputs.clone(),
                limits: AskedLimits {
                    max_seconds: Some(
                        s.max_seconds
                            .unwrap_or(u32::MAX)
                            .min(class.max_seconds)
                            .min(descriptor.limits.max_seconds),
                    ),
                },
                ..TaskBody::default()
            };
            let t = Task::received(from, &s.id, &s.capability, s.version, s.attempt, body, now);
            match work_task::arrive(c, &t).map_err(task_error)? {
                work_task::Arrival::New(_) | work_task::Arrival::Resume(_) => Ok(Arrived::Fetch),
                work_task::Arrival::Known(_) => Ok(Arrived::Answered),
                work_task::Arrival::Refused => Err(PoolError::Refused(
                    "that attempt was already answered as not known here".into(),
                )),
            }
        })
    }

    /// Whether `from` may still send a `capability` task here.
    pub(crate) fn work_still_allowed(&self, from: &str, capability: &str) -> bool {
        let (Ok(requester), Some(me)) = (pool::device_bytes(from), self.my_endpoint()) else {
            return false;
        };
        let Ok(me) = pool::device_bytes(&me) else {
            return false;
        };
        let now = unix_ms();
        self.peer_logs
            .store()
            .read(load)
            .ok()
            .flatten()
            .is_some_and(|mut pool| allowed(&mut pool, &requester, &me, capability, now).is_ok())
    }

    /// The inputs of `from`'s task arrived (or couldn't be had).
    pub(crate) fn work_inputs(
        &self,
        from: &str,
        id: &str,
        fetched: Result<(), String>,
    ) -> Result<(), RelayError> {
        let now = unix_ms();
        match fetched {
            Ok(()) => self
                .peer_logs
                .store()
                .write(|c| work_task::record(c, from, id, &Event::InputsReady, now).map(|_| ())),
            Err(_) => {
                let (from, id) = (from.to_string(), id.to_string());
                let to = from.clone();
                forge_runtime::block_on(self.rt.command("work-inputs", move |state| {
                    state.change_with(|r, c| {
                        worker_records(
                            r,
                            c.connection(),
                            &from,
                            &id,
                            &Event::InputsUnavailable,
                            now,
                        )
                    })
                }))?;
                self.try_now(&to);
                Ok(())
            }
        }
    }

    /// `from` asks to stop its task `id`: one not started yet ends
    /// Cancelled and the requester is told; a running one is marked, for
    /// the worker to stop (PR 4); a finished one stays as it is.
    pub(crate) fn work_cancel_asked(
        &self,
        from: &str,
        id: &str,
        attempt: u32,
    ) -> Result<(), RelayError> {
        let now = unix_ms();
        let Some(t) = self
            .peer_logs
            .store()
            .read(|c| work_task::task(c, from, id))?
        else {
            return Ok(());
        };
        if t.attempt != attempt || t.role != Role::Worker {
            return Ok(());
        }
        match t.state {
            TaskState::Receiving | TaskState::AwaitingApproval | TaskState::Queued => {
                let (from, id) = (from.to_string(), id.to_string());
                let (to, held) = (from.clone(), id.clone());
                let event = Event::Cancelled {
                    cause: CancelCause::Requested,
                };
                forge_runtime::block_on(self.rt.command("work-cancelled", move |state| {
                    state.change_with(|r, c| {
                        worker_records(r, c.connection(), &from, &id, &event, now)
                    })
                }))?;
                self.try_now(&to);
                forge_runtime::block_on(self.let_go_of_inputs(&held));
                Ok(())
            }
            TaskState::Running => self.peer_logs.store().write(|c| {
                work_task::record(c, from, id, &Event::CancelRequested, now).map(|_| ())
            }),
            _ => Ok(()),
        }
    }

    /// The worker `from` says where this device's task is. Only the
    /// task's own worker is heard, and only about the current attempt;
    /// an older word than what is known changes nothing.
    pub(crate) fn work_result(&self, from: &str, word: WorkerWord) -> Result<(), RelayError> {
        let now = unix_ms();
        self.peer_logs.store().write(|c| {
            let Some(mut t) = find(c, Role::Requester, &word.id)? else {
                return Err(RelayError::Declined {
                    reason: "this device asked for no such task".into(),
                });
            };
            if t.id != word.id || t.peer != from {
                return Err(RelayError::Declined {
                    reason: "this device asked for no such task".into(),
                });
            }
            let event = Event::Seen { state: word.state };
            if t.attempt != word.attempt || t.clone().apply(&event, now).is_err() {
                return Ok(());
            }
            t = work_task::record(c, &t.origin, &t.id, &event, now)?;
            if t.state.is_final() {
                t.body.failure = word.failure;
                t.body.cancelled = word.cancelled;
                work_task::put(c, &t)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::{Roles, Status};

    /// While a task's input arrives, the worker asks again every few
    /// seconds whether the requester may still send it
    /// (`work_still_allowed`); a revoked requester, or one whose grant
    /// ended, stops the fetch, and the receipt ends Failed.
    #[test]
    fn a_grant_that_goes_during_a_delivery_stops_it() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::RelayCore::with_default_servers(
            dir.path().join("worker").to_string_lossy().into_owned(),
            "worker".into(),
            crate::RelayServers::default(),
        )
        .unwrap();
        let keys = dir.path().join("keys");
        core.set_pool_keys(&keys);
        core.pool_create(&keys).unwrap();
        let me = crate::code::TOKIO
            .block_on(core.node())
            .unwrap()
            .id()
            .to_string();
        let requester = iroh::SecretKey::from_bytes(&[1; 32]).public().to_string();
        let (ask, give) = (
            Roles {
                request: true,
                donate: false,
            },
            Roles {
                request: false,
                donate: true,
            },
        );
        core.pool_admit(&keys, &me, "Worker", give).unwrap();
        core.pool_grant(&keys, &me, "file.inspect", Side::Donate, "files")
            .unwrap();
        core.pool_admit(&keys, &requester, "Laptop", ask).unwrap();
        core.pool_grant(&keys, &requester, "file.inspect", Side::Request, "files")
            .unwrap();
        assert!(core.work_still_allowed(&requester, "file.inspect"));
        assert!(!core.work_still_allowed(&requester, "media.transcode"));
        core.pool_set_standing(&keys, &requester, Status::Revoked)
            .unwrap();
        assert!(!core.work_still_allowed(&requester, "file.inspect"));
    }

    #[test]
    fn a_refusal_is_shown_safely() {
        assert_eq!(shown("no grant\u{202E}"), "no grant");
        assert_eq!(shown(&"x".repeat(500)).chars().count(), 200);
        assert_eq!(shown("a/b"), "a b");
    }
}
