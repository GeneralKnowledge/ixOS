//! Workshop tasks (W2, docs/relay-workshop.md, Tasks): the durable record
//! of one piece of work, on the device that asked for it and on the one
//! doing it, and the journal that makes sure it runs at most once.
//!
//! This part is the record, its states and its journal: pure rules
//! ([`Task::apply`]) and the rows that keep them in `relay.db`. Nothing
//! here sends a task or runs one yet.

use std::collections::BTreeMap;

use forge_storage::rusqlite::{self, params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::model::RelayError;
use crate::store::{json, parse};

/// How far apart two `progress` rows of one task are, at least: a newer
/// one within this replaces the last.
pub const PROGRESS_EVERY_MS: i64 = 10_000;

/// A task id: 16 random bytes, as hex. Unique per requester; the worker
/// keys a task by (requester, id).
pub fn new_task_id() -> String {
    crate::hex::hex(&crate::hex::random()[..16])
}

/// Whether `id` is a task id: 32 lowercase hex characters.
pub fn valid_task_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Which side of a task this device is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Asked for it.
    Requester,
    /// Does it.
    Worker,
}

impl Role {
    fn word(self) -> &'static str {
        match self {
            Role::Requester => "requester",
            Role::Worker => "worker",
        }
    }
}

/// Where a task is. Completed, Failed, Declined, Cancelled, Expired and
/// Interrupted are final for an attempt.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Being put together on the requester; nothing sent.
    Draft,
    /// In the requester's outbox; the worker hasn't said it has it.
    Submitted,
    /// A receipt on the worker: the submission arrived and its inputs
    /// are being fetched. Never answered as "not known".
    Receiving,
    /// Recorded on the worker, inputs here; its person hasn't approved.
    AwaitingApproval,
    /// Approved (or automatic), waiting its turn.
    Queued,
    /// Started: `started` is in the journal before the worker is called.
    Running,
    Completed,
    /// Ended with one of the [`Failure`]s.
    Failed,
    /// The worker's person said no, or it was refused on arrival.
    Declined,
    /// Stopped on request, or because the grant or trust went.
    Cancelled,
    /// Not started by its deadline. On the requester, only once the
    /// worker said so, or said it never heard of the task.
    Expired,
    /// The requester can't tell: its outbox gave up, or the worker went
    /// before it answered. Not final, never retried; only the worker's
    /// answer moves it on.
    OutcomeUnknown,
    /// Was running when the worker stopped. Never run again by itself.
    Interrupted,
    /// A worker's tombstone for a task it told the requester it never
    /// had: a late submission of that attempt is refused, and only the
    /// next attempt is accepted.
    NotKnown,
}

impl TaskState {
    pub fn is_final(self) -> bool {
        matches!(
            self,
            TaskState::Completed
                | TaskState::Failed
                | TaskState::Declined
                | TaskState::Cancelled
                | TaskState::Expired
                | TaskState::Interrupted
                | TaskState::NotKnown
        )
    }

    /// Whether the person can ask for another attempt.
    pub fn can_retry(self) -> bool {
        matches!(
            self,
            TaskState::Failed
                | TaskState::Cancelled
                | TaskState::Interrupted
                | TaskState::Expired
                | TaskState::NotKnown
        )
    }

    /// How far along: a state is never followed by an earlier one within
    /// an attempt. Every state the worker reports has its own rank, so a
    /// late answer can't pass for a newer one of equal rank.
    fn rank(self) -> u8 {
        match self {
            TaskState::Draft => 0,
            TaskState::Submitted | TaskState::OutcomeUnknown => 1,
            TaskState::Receiving => 2,
            TaskState::AwaitingApproval => 3,
            TaskState::Queued => 4,
            TaskState::Running => 5,
            _ => 6,
        }
    }

    fn word(self) -> &'static str {
        match self {
            TaskState::Draft => "draft",
            TaskState::Submitted => "submitted",
            TaskState::Receiving => "receiving",
            TaskState::AwaitingApproval => "awaiting_approval",
            TaskState::Queued => "queued",
            TaskState::Running => "running",
            TaskState::Completed => "completed",
            TaskState::Failed => "failed",
            TaskState::Declined => "declined",
            TaskState::Cancelled => "cancelled",
            TaskState::Expired => "expired",
            TaskState::Interrupted => "interrupted",
            TaskState::OutcomeUnknown => "outcome_unknown",
            TaskState::NotKnown => "not_known",
        }
    }
}

/// Why a task failed: one closed list for every capability, so the app
/// can explain each.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// No grant, a person's device, or trust gone.
    NotAllowed,
    /// The worker doesn't run that contract version.
    UnsupportedVersion,
    /// Params or inputs don't match the descriptor.
    InvalidRequest,
    /// An input couldn't be fetched or failed verification.
    InputUnavailable,
    /// An input or the outputs went over a limit.
    TooLarge,
    /// Ran past its time limit.
    TimedOut,
    /// The worker or its tool failed; `detail` is short and holds no
    /// content.
    WorkerFailed { detail: String },
    /// The capability was turned off, or its tool is missing.
    WorkerUnavailable,
}

/// Why a task was cancelled.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CancelCause {
    /// The requester asked.
    Requested,
    /// The worker's person stopped it.
    Worker,
    /// The grant, or trust in the requester, went.
    Revoked,
}

/// How a run ended.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Failed { failure: Failure },
    Cancelled { cause: CancelCause },
}

/// A file a task takes or gives: a reference, never its bytes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    /// BLAKE3 of its bytes, hex: the blob it travels as.
    pub hash: String,
    pub name: String,
    pub size: u64,
    /// What it is, for people: "text", "image", "report".
    pub kind: String,
}

/// A parameter's value, as the descriptor's [`crate::workshop::ParamKind`]
/// allows.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParamValue {
    Choice(String),
    Flag(bool),
    Number(i64),
}

/// What the requester asks for; the worker uses the smaller of this and
/// its own limits.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct AskedLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<u32>,
}

/// One task as this device keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// The requester's endpoint id, from the authenticated connection.
    pub origin: String,
    /// The task id (hex).
    pub id: String,
    pub role: Role,
    /// The other device: the worker on the requester, the requester on
    /// the worker.
    pub peer: String,
    pub capability: String,
    pub version: u16,
    /// 1, then one more for each explicit retry.
    pub attempt: u32,
    pub state: TaskState,
    pub created_ms: i64,
    pub changed_ms: i64,
    pub body: TaskBody,
}

/// The parts of a task kept as JSON in its row.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskBody {
    #[serde(default)]
    pub inputs: Vec<Artifact>,
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    #[serde(default)]
    pub limits: AskedLimits,
    /// A task not started by then ends Expired (ms since the epoch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<Artifact>,
    /// Why it failed, once it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
    /// Why it was cancelled, once it has been.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<CancelCause>,
    /// On the requester: why the worker refused it on arrival, in the
    /// worker's words (short, made safe to show). Never task content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// On the worker: what its run has used so far, then in all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// What a run used, measured on the worker (first milestone PR 4): CPU
/// time, its highest memory and its time running. Measured on the child
/// process itself; once runs have their own cgroup scope (enforced
/// limits), from the scope's `cpu.stat` and `memory.peak`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub cpu_ms: u64,
    pub peak_memory_kb: u64,
    pub wall_ms: u64,
}

/// What happened to a task: one row of its journal. **No content:** no
/// file names beyond the task's own, no parameters' text, no outputs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "event")]
pub enum Event {
    // The requester's.
    /// Put in the outbox.
    Submitted,
    /// The worker recorded it (the outbox's Done).
    Delivered,
    /// The worker said where the task is (a status answer or its result).
    Seen {
        state: TaskState,
    },
    /// The outbox ended the submission with no answer, or the worker was
    /// revoked or forgotten first.
    OutcomeUnknown,
    /// The worker said it never recorded the task: the only way a
    /// requester's task becomes Expired.
    NotKnown,
    // The worker's.
    /// Recorded here, inputs fetched and verified.
    Received,
    /// Refused: by its person (`failure` empty), or on arrival.
    Declined {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<Failure>,
    },
    /// Its person said yes.
    Approved,
    /// Inputs fetched and verified: the receipt becomes the task.
    InputsReady,
    /// The inputs couldn't be had: the receipt ends Failed.
    InputsUnavailable,
    /// Waiting its turn without needing approval (an automatic grant).
    Queued,
    /// Committed before the worker is called.
    Started,
    /// At most one row per [`PROGRESS_EVERY_MS`].
    Progress {
        done: u64,
        total: u64,
    },
    /// After the worker returned, with the outputs stored.
    Finished {
        outcome: Outcome,
    },
    ResultQueued,
    /// Was running when this device stopped.
    Interrupted,
    // Either side's.
    /// Stopped before it started.
    Cancelled {
        cause: CancelCause,
    },
    CancelRequested,
    /// Not started by its deadline (worker only).
    Expired,
    /// The other side has the result.
    ResultDelivered,
    /// Another attempt: exactly one more than the last.
    Retry {
        attempt: u32,
    },
    /// Its kept inputs were let go (the retry window ended).
    InputsReleased,
    /// Its outputs were let go.
    Purged,
}

impl Event {
    fn name(&self) -> &'static str {
        match self {
            Event::Submitted => "submitted",
            Event::Delivered => "delivered",
            Event::Seen { .. } => "seen",
            Event::OutcomeUnknown => "outcome_unknown",
            Event::NotKnown => "not_known",
            Event::Received => "received",
            Event::Declined { .. } => "declined",
            Event::Approved => "approved",
            Event::InputsReady => "inputs_ready",
            Event::InputsUnavailable => "inputs_unavailable",
            Event::Queued => "queued",
            Event::Started => "started",
            Event::Progress { .. } => "progress",
            Event::Finished { .. } => "finished",
            Event::ResultQueued => "result_queued",
            Event::Interrupted => "interrupted",
            Event::Cancelled { .. } => "cancelled",
            Event::CancelRequested => "cancel_requested",
            Event::Expired => "expired",
            Event::ResultDelivered => "result_delivered",
            Event::Retry { .. } => "retry",
            Event::InputsReleased => "inputs_released",
            Event::Purged => "purged",
        }
    }
}

/// One row of a journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub at_ms: i64,
    pub attempt: u32,
    pub event: Event,
}

/// Why an event can't happen to a task now.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TaskError {
    #[error("a {role} can't record {event}")]
    WrongSide {
        role: &'static str,
        event: &'static str,
    },
    #[error("{event} can't happen to a task that is {state}")]
    NotNow {
        event: &'static str,
        state: &'static str,
    },
    #[error("the next attempt is {expected}, not {asked}")]
    WrongAttempt { expected: u32, asked: u32 },
    #[error("no task {id} from {origin}")]
    Unknown { origin: String, id: String },
    #[error("task {id} isn't a well-formed submission")]
    Malformed { id: String },
    #[error("task {id} from {origin} is already recorded")]
    Exists { origin: String, id: String },
}

impl From<TaskError> for RelayError {
    fn from(err: TaskError) -> Self {
        RelayError::Storage {
            reason: err.to_string(),
        }
    }
}

impl Task {
    /// A task this device is putting together, to ask `worker` for.
    pub fn draft(
        me: &str,
        worker: &str,
        capability: &str,
        version: u16,
        body: TaskBody,
        now_ms: i64,
    ) -> Self {
        Self {
            origin: me.to_string(),
            id: new_task_id(),
            role: Role::Requester,
            peer: worker.to_string(),
            capability: capability.to_string(),
            version,
            attempt: 1,
            state: TaskState::Draft,
            created_ms: now_ms,
            changed_ms: now_ms,
            body,
        }
    }

    /// A task `origin` asked this device for, as its receipt: recorded on
    /// arrival from the submission's own fields, before any input is
    /// fetched, so the worker never says it doesn't know it.
    pub fn received(
        origin: &str,
        id: &str,
        capability: &str,
        version: u16,
        attempt: u32,
        body: TaskBody,
        now_ms: i64,
    ) -> Self {
        Self {
            origin: origin.to_string(),
            id: id.to_string(),
            role: Role::Worker,
            peer: origin.to_string(),
            capability: capability.to_string(),
            version,
            attempt,
            state: TaskState::Receiving,
            created_ms: now_ms,
            changed_ms: now_ms,
            body,
        }
    }

    /// Whether `event` may happen now, and what the task is after it.
    /// Pure: the store calls it and saves both or neither.
    pub fn apply(&mut self, event: &Event, now_ms: i64) -> Result<(), TaskError> {
        use Event as E;
        use TaskState as S;
        let state = self.state;
        let worker = self.role == Role::Worker;
        let not_now = || TaskError::NotNow {
            event: event.name(),
            state: state.word(),
        };
        let wrong_side = || TaskError::WrongSide {
            role: self.role.word(),
            event: event.name(),
        };
        let next = match event {
            E::Submitted | E::Delivered | E::Seen { .. } | E::OutcomeUnknown | E::NotKnown
                if worker =>
            {
                return Err(wrong_side())
            }
            E::OutcomeUnknown => match state {
                // Asked and not answered: anything short of a final state
                // the worker reported.
                _ if state.is_final() || state == S::Draft => return Err(not_now()),
                _ => S::OutcomeUnknown,
            },
            // Only after the delivery ended: while it is still in the
            // outbox, "not known" may just mean "not arrived yet".
            E::NotKnown => match state {
                S::OutcomeUnknown => S::Expired,
                _ => return Err(not_now()),
            },
            E::Submitted => match state {
                S::Draft => S::Submitted,
                _ => return Err(not_now()),
            },
            E::Delivered => match state {
                S::Submitted | S::OutcomeUnknown => state,
                _ if state.rank() > S::Submitted.rank() => state,
                _ => return Err(not_now()),
            },
            E::Seen { state: seen } => {
                // NotKnown is the worker's tombstone, never a requester's
                // state: only the NotKnown event (to Expired) carries it.
                if matches!(
                    *seen,
                    S::Draft | S::Submitted | S::OutcomeUnknown | S::NotKnown
                ) {
                    return Err(not_now());
                }
                if state == S::Draft {
                    return Err(not_now());
                }
                if state.is_final() {
                    // A final state stays; hearing it again is fine.
                    if *seen == state {
                        state
                    } else {
                        return Err(not_now());
                    }
                } else if seen.rank() >= state.rank() {
                    *seen
                } else {
                    // An older answer than what's known: keep what's known.
                    state
                }
            }
            E::Received
            | E::Declined { .. }
            | E::Approved
            | E::InputsReady
            | E::InputsUnavailable
            | E::Queued
            | E::Started
            | E::Progress { .. }
            | E::Finished { .. }
            | E::ResultQueued
            | E::Interrupted
                if !worker =>
            {
                return Err(wrong_side())
            }
            E::Received => match state {
                S::Receiving => state,
                _ => return Err(not_now()),
            },
            E::InputsReady => match state {
                S::Receiving => S::AwaitingApproval,
                _ => return Err(not_now()),
            },
            E::InputsUnavailable => match state {
                S::Receiving => S::Failed,
                _ => return Err(not_now()),
            },
            E::Declined { .. } => match state {
                S::AwaitingApproval => S::Declined,
                _ => return Err(not_now()),
            },
            E::Approved | E::Queued => match state {
                S::AwaitingApproval => S::Queued,
                _ => return Err(not_now()),
            },
            E::Started => match state {
                S::Queued => S::Running,
                _ => return Err(not_now()),
            },
            E::Progress { .. } => match state {
                S::Running => state,
                _ => return Err(not_now()),
            },
            E::Finished { outcome } => match state {
                S::Running => match outcome {
                    Outcome::Completed => S::Completed,
                    Outcome::Failed { .. } => S::Failed,
                    Outcome::Cancelled { .. } => S::Cancelled,
                },
                _ => return Err(not_now()),
            },
            E::Interrupted => match state {
                S::Running => S::Interrupted,
                _ => return Err(not_now()),
            },
            E::ResultQueued => match state {
                _ if state.is_final() => state,
                _ => return Err(not_now()),
            },
            E::Cancelled { .. } => match state {
                S::Receiving | S::AwaitingApproval | S::Queued if worker => S::Cancelled,
                S::Draft | S::Submitted if !worker => S::Cancelled,
                _ => return Err(not_now()),
            },
            E::CancelRequested => match state {
                _ if state.is_final() || state == S::Draft => return Err(not_now()),
                _ => state,
            },
            E::Expired => match state {
                S::AwaitingApproval | S::Queued if worker => S::Expired,
                _ => return Err(not_now()),
            },
            E::ResultDelivered | E::InputsReleased | E::Purged => match state {
                _ if state.is_final() => state,
                _ => return Err(not_now()),
            },
            E::Retry { attempt } => {
                if !state.can_retry() {
                    return Err(not_now());
                }
                let expected = self.attempt + 1;
                if *attempt != expected {
                    return Err(TaskError::WrongAttempt {
                        expected,
                        asked: *attempt,
                    });
                }
                self.attempt = expected;
                self.body.outputs.clear();
                self.body.failure = None;
                self.body.cancelled = None;
                self.body.note = None;
                // On the worker, the inputs are fetched (or found kept) and
                // verified again, and approval applies again.
                if worker {
                    S::Receiving
                } else {
                    S::Submitted
                }
            }
        };
        match event {
            E::InputsUnavailable => self.body.failure = Some(Failure::InputUnavailable),
            E::Finished {
                outcome: Outcome::Failed { failure },
            }
            | E::Declined {
                failure: Some(failure),
            } => self.body.failure = Some(failure.clone()),
            E::Finished {
                outcome: Outcome::Cancelled { cause },
            }
            | E::Cancelled { cause } => self.body.cancelled = Some(*cause),
            _ => {}
        }
        self.state = next;
        self.changed_ms = now_ms;
        Ok(())
    }
}

// The rows.

fn role_from(word: &str) -> Result<Role, RelayError> {
    parse(&format!("\"{word}\""))
}

fn state_from(word: &str) -> Result<TaskState, RelayError> {
    parse(&format!("\"{word}\""))
}

const TASK_COLUMNS: &str = "origin, id, role, peer, capability, version, attempt, state, \
                            created_ms, changed_ms, body";

/// A row as read, before its words are checked.
struct Row {
    origin: String,
    id: String,
    role: String,
    peer: String,
    capability: String,
    version: u16,
    attempt: u32,
    state: String,
    created_ms: i64,
    changed_ms: i64,
    body: String,
}

fn read_task(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        origin: r.get(0)?,
        id: r.get(1)?,
        role: r.get(2)?,
        peer: r.get(3)?,
        capability: r.get(4)?,
        version: r.get(5)?,
        attempt: r.get(6)?,
        state: r.get(7)?,
        created_ms: r.get(8)?,
        changed_ms: r.get(9)?,
        body: r.get(10)?,
    })
}

fn assemble(r: Row) -> Result<Task, RelayError> {
    Ok(Task {
        role: role_from(&r.role)?,
        state: state_from(&r.state)?,
        body: parse(&r.body)?,
        origin: r.origin,
        id: r.id,
        peer: r.peer,
        capability: r.capability,
        version: r.version,
        attempt: r.attempt,
        created_ms: r.created_ms,
        changed_ms: r.changed_ms,
    })
}

/// The task `id` from `origin`, if recorded.
pub(crate) fn task(c: &Connection, origin: &str, id: &str) -> Result<Option<Task>, RelayError> {
    c.query_row(
        &format!("SELECT {TASK_COLUMNS} FROM work_tasks WHERE origin = ?1 AND id = ?2"),
        params![origin, id],
        read_task,
    )
    .optional()?
    .map(assemble)
    .transpose()
}

/// This device's tasks on one side, oldest first.
pub(crate) fn tasks(c: &Connection, role: Role) -> Result<Vec<Task>, RelayError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {TASK_COLUMNS} FROM work_tasks WHERE role = ?1 ORDER BY created_ms, id"
    ))?;
    let rows = stmt.query_map(params![role.word()], read_task)?;
    rows.map(|r| assemble(r?)).collect()
}

pub(crate) fn put(c: &Connection, t: &Task) -> Result<(), RelayError> {
    c.execute(
        &format!(
            "INSERT OR REPLACE INTO work_tasks ({TASK_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"
        ),
        params![
            t.origin,
            t.id,
            t.role.word(),
            t.peer,
            t.capability,
            t.version,
            t.attempt,
            t.state.word(),
            t.created_ms,
            t.changed_ms,
            json(&t.body)?,
        ],
    )?;
    Ok(())
}

fn log(c: &Connection, t: &Task, event: &Event, at_ms: i64) -> Result<(), RelayError> {
    if let Event::Progress { .. } = event {
        // Coalesced: a newer progress row within the window replaces the
        // last one, if that was progress too.
        let last: Option<(i64, i64, String)> = c
            .query_row(
                "SELECT seq, at_ms, event FROM work_events WHERE origin = ?1 AND id = ?2 \
                 ORDER BY seq DESC LIMIT 1",
                params![t.origin, t.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((seq, last_at, body)) = last {
            let was_progress = matches!(parse::<Event>(&body)?, Event::Progress { .. });
            if was_progress && at_ms - last_at < PROGRESS_EVERY_MS {
                c.execute(
                    "UPDATE work_events SET event = ?1 WHERE origin = ?2 AND id = ?3 AND seq = ?4",
                    params![json(event)?, t.origin, t.id, seq],
                )?;
                return Ok(());
            }
        }
    }
    c.execute(
        "INSERT INTO work_events (origin, id, seq, at_ms, attempt, event) \
         VALUES (?1, ?2, \
           (SELECT COALESCE(MAX(seq), 0) + 1 FROM work_events WHERE origin = ?1 AND id = ?2), \
           ?3, ?4, ?5)",
        params![t.origin, t.id, at_ms, t.attempt, json(event)?],
    )?;
    Ok(())
}

/// Records a new task with its first event (`Received` on a worker; none
/// on a requester's draft). Refuses one already recorded: a duplicate
/// submission is answered from the record, never recorded again.
pub(crate) fn create(c: &Connection, t: &Task) -> Result<(), RelayError> {
    if task(c, &t.origin, &t.id)?.is_some() {
        return Err(TaskError::Exists {
            origin: t.origin.clone(),
            id: t.id.clone(),
        }
        .into());
    }
    put(c, t)?;
    if t.role == Role::Worker {
        log(c, t, &Event::Received, t.created_ms)?;
    }
    Ok(())
}

/// Applies `event` to the task and journals it, together. Run it inside
/// the transaction that does whatever the event says (stores the outputs,
/// queues the result), so the two can't disagree.
pub(crate) fn record(
    c: &Connection,
    origin: &str,
    id: &str,
    event: &Event,
    now_ms: i64,
) -> Result<Task, RelayError> {
    let mut t = task(c, origin, id)?.ok_or_else(|| TaskError::Unknown {
        origin: origin.to_string(),
        id: id.to_string(),
    })?;
    t.apply(event, now_ms)?;
    put(c, &t)?;
    log(c, &t, event, now_ms)?;
    Ok(t)
}

/// A task's journal, in order.
pub(crate) fn journal(c: &Connection, origin: &str, id: &str) -> Result<Vec<Entry>, RelayError> {
    let mut stmt = c.prepare(
        "SELECT at_ms, attempt, event FROM work_events WHERE origin = ?1 AND id = ?2 ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![origin, id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, u32>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    rows.map(|r| {
        let (at_ms, attempt, event) = r?;
        Ok(Entry {
            at_ms,
            attempt,
            event: parse(&event)?,
        })
    })
    .collect()
}

/// On startup: every task this device was running when it stopped
/// becomes Interrupted (`started` with no `finished`). None is run again;
/// the caller queues each one's result (state only) to its requester.
pub(crate) fn interrupt_unfinished(c: &Connection, now_ms: i64) -> Result<Vec<Task>, RelayError> {
    let running: Vec<Task> = tasks(c, Role::Worker)?
        .into_iter()
        .filter(|t| t.state == TaskState::Running)
        .collect();
    running
        .iter()
        .map(|t| record(c, &t.origin, &t.id, &Event::Interrupted, now_ms))
        .collect()
}

/// What became of a submission that arrived (journal rule 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Arrival {
    /// New: its receipt is written; fetch its inputs.
    New(Task),
    /// An earlier delivery was cut off before Done: carry on fetching.
    Resume(Task),
    /// Already recorded: answer from the record, fetch nothing, never
    /// start it again (rule 2).
    Known(Task),
    /// This attempt was answered "not known" already: a late copy of it
    /// is refused, so it can never run beside a retry.
    Refused,
}

/// Rule 1 and 2 on the worker: looks the submission up before anything
/// is fetched, and writes its receipt if it is new.
pub(crate) fn arrive(c: &Connection, t: &Task) -> Result<Arrival, RelayError> {
    if !is_receipt(t) {
        return Err(TaskError::Malformed { id: t.id.clone() }.into());
    }
    match task(c, &t.origin, &t.id)? {
        None => {
            create(c, t)?;
            Ok(Arrival::New(t.clone()))
        }
        Some(known) if known.state == TaskState::NotKnown => {
            if t.attempt == known.attempt + 1 {
                // A retry of a task this worker never had travels as a
                // fresh submission of the next attempt.
                put(c, t)?;
                log(c, t, &Event::Received, t.created_ms)?;
                Ok(Arrival::New(t.clone()))
            } else {
                Ok(Arrival::Refused)
            }
        }
        Some(known) if known.state == TaskState::Receiving => Ok(Arrival::Resume(known)),
        Some(known) => Ok(Arrival::Known(known)),
    }
}

/// Whether `t` is a well-formed receipt from a submission: the worker's,
/// receiving, keyed by a task id, from its own origin, for a capability
/// name and an attempt from 1. Anything else never touches the record.
fn is_receipt(t: &Task) -> bool {
    t.role == Role::Worker
        && t.state == TaskState::Receiving
        && valid_task_id(&t.id)
        && !t.origin.is_empty()
        && t.peer == t.origin
        && crate::workshop::valid_name(&t.capability)
        && t.version >= 1
        && t.attempt >= 1
}

/// The receipts this worker was fetching inputs for when it stopped:
/// startup carries on with each, or ends it with `InputsUnavailable`.
pub(crate) fn receipts(c: &Connection) -> Result<Vec<Task>, RelayError> {
    Ok(tasks(c, Role::Worker)?
        .into_iter()
        .filter(|t| t.state == TaskState::Receiving)
        .collect())
}

/// The worker's answer to a status ask for one task (Reconciling).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// Its state and attempt; a tombstone answers too.
    Known { state: TaskState, attempt: u32 },
    /// Never had it. For a reconciliation a `not_known` tombstone is
    /// written in the same transaction, before this is said.
    NotKnown,
    /// It may have, but its history for this requester was cleared.
    NoHistory,
}

fn cleared_key(origin: &str) -> String {
    format!("work_history_cleared:{origin}")
}

/// What a status ask is for (Reconciling).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// An open task still in the requester's outbox: nothing is written,
    /// so a submission on its way is never fenced.
    Check,
    /// A task the requester holds as OutcomeUnknown (its delivery ended):
    /// a "not known" answer is fenced with a tombstone.
    Reconcile,
}

/// Answers a status ask from `origin` about its task `id`, attempt
/// `attempt`. Run inside one write transaction: the lookup and the
/// tombstone are one check-and-write, ordered against a submission's
/// receipt, and the answer goes only once it commits.
pub(crate) fn status(
    c: &Connection,
    origin: &str,
    id: &str,
    attempt: u32,
    ask: Ask,
    now_ms: i64,
) -> Result<Status, RelayError> {
    if let Some(t) = task(c, origin, id)? {
        return Ok(Status::Known {
            state: t.state,
            attempt: t.attempt,
        });
    }
    let cleared: Option<String> = c
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![cleared_key(origin)],
            |r| r.get(0),
        )
        .optional()?;
    if cleared.is_some() {
        return Ok(Status::NoHistory);
    }
    if ask == Ask::Check {
        return Ok(Status::NotKnown);
    }
    let tombstone = Task {
        origin: origin.to_string(),
        id: id.to_string(),
        role: Role::Worker,
        peer: origin.to_string(),
        capability: String::new(),
        version: 0,
        attempt,
        state: TaskState::NotKnown,
        created_ms: now_ms,
        changed_ms: now_ms,
        body: TaskBody::default(),
    };
    put(c, &tombstone)?;
    Ok(Status::NotKnown)
}

/// Lets a finished task's contents go, keeping its tombstone (key,
/// attempt, final state), so "not known" stays a true answer.
pub(crate) fn purge(
    c: &Connection,
    origin: &str,
    id: &str,
    now_ms: i64,
) -> Result<Task, RelayError> {
    let mut t = record(c, origin, id, &Event::Purged, now_ms)?;
    t.body = TaskBody::default();
    put(c, &t)?;
    Ok(t)
}

/// The worker's person clears Workshop history for `origin`: its tasks,
/// tombstones and journals go, and from then on the worker answers
/// `NoHistory`, never `NotKnown`, about anything from it it doesn't hold.
pub(crate) fn clear_history(c: &Connection, origin: &str, now_ms: i64) -> Result<(), RelayError> {
    c.execute(
        "DELETE FROM work_events WHERE origin = ?1 AND id IN \
         (SELECT id FROM work_tasks WHERE origin = ?1 AND role = 'worker')",
        params![origin],
    )?;
    c.execute(
        "DELETE FROM work_tasks WHERE origin = ?1 AND role = 'worker'",
        params![origin],
    )?;
    c.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![cleared_key(origin), now_ms.to_string()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    const PHONE: &str = "phone";
    const LAPTOP: &str = "laptop";
    const ID: &str = "00112233445566778899aabbccddeeff";

    /// A task past its receipt: inputs here, awaiting approval.
    fn ready(mut t: Task) -> Task {
        t.apply(&Event::InputsReady, t.created_ms).unwrap();
        t
    }

    fn worker_task() -> Task {
        ready(Task::received(
            PHONE,
            ID,
            "file.inspect",
            1,
            1,
            TaskBody::default(),
            100,
        ))
    }

    fn run(t: &mut Task, events: &[Event]) {
        for (n, e) in events.iter().enumerate() {
            t.apply(e, 200 + n as i64)
                .unwrap_or_else(|err| panic!("{e:?}: {err}"));
        }
    }

    #[test]
    fn ids_are_sixteen_random_bytes() {
        let (a, b) = (new_task_id(), new_task_id());
        assert!(valid_task_id(&a) && valid_task_id(&b));
        assert_ne!(a, b);
        for bad in [
            "",
            "00",
            &ID.to_uppercase(),
            &format!("{ID}00"),
            "zz112233445566778899aabbccddeeff",
        ] {
            assert!(!valid_task_id(bad), "{bad}");
        }
    }

    #[test]
    fn a_worker_task_goes_through_approval_to_its_end() {
        let mut t = worker_task();
        assert_eq!(t.state, TaskState::AwaitingApproval);
        run(&mut t, &[Event::Approved, Event::Started]);
        assert_eq!(t.state, TaskState::Running);
        run(
            &mut t,
            &[
                Event::Progress { done: 1, total: 2 },
                Event::Finished {
                    outcome: Outcome::Completed,
                },
                Event::ResultQueued,
                Event::ResultDelivered,
                Event::Purged,
            ],
        );
        assert_eq!(t.state, TaskState::Completed);
        assert_eq!(t.changed_ms, 204);
    }

    #[test]
    fn an_automatic_task_is_queued_without_approval() {
        let mut t = worker_task();
        run(&mut t, &[Event::Queued, Event::Started]);
        assert_eq!(t.state, TaskState::Running);
    }

    #[test]
    fn nothing_runs_twice_or_out_of_order() {
        let mut t = worker_task();
        // Not before approval.
        assert!(matches!(
            t.apply(&Event::Started, 1),
            Err(TaskError::NotNow { .. })
        ));
        run(&mut t, &[Event::Approved, Event::Started]);
        // Started once only, and approval is over.
        for e in [
            Event::Started,
            Event::Approved,
            Event::Queued,
            Event::Expired,
        ] {
            assert!(t.apply(&e, 1).is_err(), "{e:?}");
        }
        run(
            &mut t,
            &[Event::Finished {
                outcome: Outcome::Failed {
                    failure: Failure::TimedOut,
                },
            }],
        );
        assert_eq!(t.state, TaskState::Failed);
        assert_eq!(t.body.failure, Some(Failure::TimedOut));
        // A final task stays final.
        for e in [
            Event::Started,
            Event::Progress { done: 1, total: 1 },
            Event::Interrupted,
            Event::CancelRequested,
            Event::Finished {
                outcome: Outcome::Completed,
            },
        ] {
            assert!(t.apply(&e, 1).is_err(), "{e:?}");
        }
    }

    #[test]
    fn each_side_records_only_its_own_events() {
        let mut t = worker_task();
        for e in [
            Event::Submitted,
            Event::Delivered,
            Event::Seen {
                state: TaskState::Queued,
            },
            Event::OutcomeUnknown,
            Event::NotKnown,
        ] {
            assert!(
                matches!(t.apply(&e, 1), Err(TaskError::WrongSide { .. })),
                "{e:?}"
            );
        }
        let mut r = Task::draft(PHONE, LAPTOP, "file.inspect", 1, TaskBody::default(), 1);
        for e in [
            Event::Received,
            Event::Approved,
            Event::Started,
            Event::Interrupted,
        ] {
            assert!(
                matches!(r.apply(&e, 1), Err(TaskError::WrongSide { .. })),
                "{e:?}"
            );
        }
    }

    #[test]
    fn a_requester_follows_the_worker_and_never_goes_back() {
        let mut r = Task::draft(PHONE, LAPTOP, "file.inspect", 1, TaskBody::default(), 1);
        assert_eq!(
            (r.role, r.state, r.attempt),
            (Role::Requester, TaskState::Draft, 1)
        );
        assert!(valid_task_id(&r.id));
        // Nothing heard about a task never sent.
        assert!(r
            .apply(
                &Event::Seen {
                    state: TaskState::Queued
                },
                1
            )
            .is_err());
        run(&mut r, &[Event::Submitted, Event::Delivered]);
        assert_eq!(r.state, TaskState::Submitted);
        run(
            &mut r,
            &[Event::Seen {
                state: TaskState::Running,
            }],
        );
        // An older status answer arriving late changes nothing.
        run(
            &mut r,
            &[Event::Seen {
                state: TaskState::Queued,
            }],
        );
        assert_eq!(r.state, TaskState::Running);
        run(
            &mut r,
            &[Event::Seen {
                state: TaskState::Completed,
            }],
        );
        // The same result twice is fine; a different end is not.
        run(
            &mut r,
            &[Event::Seen {
                state: TaskState::Completed,
            }],
        );
        assert!(r
            .apply(
                &Event::Seen {
                    state: TaskState::Failed
                },
                1
            )
            .is_err());
        assert_eq!(r.state, TaskState::Completed);
        // A completed task isn't retried.
        assert!(r.apply(&Event::Retry { attempt: 2 }, 1).is_err());
    }

    #[test]
    fn a_requester_with_no_answer_never_guesses_and_never_retries() {
        let mut r = Task::draft(PHONE, LAPTOP, "file.inspect", 1, TaskBody::default(), 1);
        assert!(
            r.apply(&Event::OutcomeUnknown, 1).is_err(),
            "a draft isn't sent"
        );
        run(&mut r, &[Event::Submitted]);
        // Its own outbox can't make it Expired, and a "not known" while
        // the submission may still be on its way means nothing.
        assert!(r.apply(&Event::Expired, 1).is_err());
        assert!(r.apply(&Event::NotKnown, 1).is_err());
        // The acknowledgement was lost and the outbox gave up.
        run(&mut r, &[Event::OutcomeUnknown]);
        assert_eq!(r.state, TaskState::OutcomeUnknown);
        assert!(!r.state.is_final());
        assert!(matches!(
            r.apply(&Event::Retry { attempt: 2 }, 1),
            Err(TaskError::NotNow { .. })
        ));
        // The worker had it after all, and finished it: no retry.
        let mut done = r.clone();
        run(
            &mut done,
            &[Event::Seen {
                state: TaskState::Completed,
            }],
        );
        assert!(done.apply(&Event::Retry { attempt: 2 }, 1).is_err());
        // Still running there: followed, and still no retry.
        let mut running = r.clone();
        run(
            &mut running,
            &[Event::Seen {
                state: TaskState::Running,
            }],
        );
        assert!(running.apply(&Event::Retry { attempt: 2 }, 1).is_err());
        // Never heard of it: now it expired, and only now a retry.
        run(&mut r, &[Event::NotKnown]);
        assert_eq!(r.state, TaskState::Expired);
        run(&mut r, &[Event::Retry { attempt: 2 }]);
        assert_eq!((r.state, r.attempt), (TaskState::Submitted, 2));
    }

    #[test]
    fn a_retry_is_exactly_the_next_attempt_and_asks_again() {
        let mut t = worker_task();
        run(
            &mut t,
            &[Event::Approved, Event::Started, Event::Interrupted],
        );
        assert_eq!(t.state, TaskState::Interrupted);
        for asked in [1, 3] {
            assert_eq!(
                t.apply(&Event::Retry { attempt: asked }, 1),
                Err(TaskError::WrongAttempt { expected: 2, asked })
            );
        }
        run(&mut t, &[Event::Retry { attempt: 2 }]);
        // The inputs are checked again, then approval applies again.
        assert_eq!((t.state, t.attempt), (TaskState::Receiving, 2));
        assert!(t.apply(&Event::Approved, 1).is_err());
        run(&mut t, &[Event::InputsReady, Event::Approved]);
        // Not again until this attempt ends.
        assert!(t.apply(&Event::Retry { attempt: 3 }, 1).is_err());
    }

    #[test]
    fn cancelling_before_and_during_a_run() {
        let mut waiting = worker_task();
        run(
            &mut waiting,
            &[
                Event::CancelRequested,
                Event::Cancelled {
                    cause: CancelCause::Revoked,
                },
            ],
        );
        assert_eq!(waiting.state, TaskState::Cancelled);
        assert_eq!(waiting.body.cancelled, Some(CancelCause::Revoked));

        let mut running = worker_task();
        run(
            &mut running,
            &[Event::Queued, Event::Started, Event::CancelRequested],
        );
        // A running task is stopped by its worker, which then returns.
        assert!(running
            .apply(
                &Event::Cancelled {
                    cause: CancelCause::Requested
                },
                1
            )
            .is_err());
        run(
            &mut running,
            &[Event::Finished {
                outcome: Outcome::Cancelled {
                    cause: CancelCause::Requested,
                },
            }],
        );
        assert_eq!(running.state, TaskState::Cancelled);
    }

    #[test]
    fn declined_on_arrival_keeps_why() {
        let mut t = worker_task();
        run(
            &mut t,
            &[Event::Declined {
                failure: Some(Failure::UnsupportedVersion),
            }],
        );
        assert_eq!(t.state, TaskState::Declined);
        assert_eq!(t.body.failure, Some(Failure::UnsupportedVersion));
        assert!(!t.state.can_retry());
    }

    #[test]
    fn the_journal_is_saved_with_the_task_and_reads_back() {
        let store = Store::in_memory();
        let mut body = TaskBody::default();
        body.inputs.push(Artifact {
            hash: "ab".repeat(32),
            name: "notes.txt".into(),
            size: 12,
            kind: "text".into(),
        });
        body.deadline_ms = Some(9_000);
        let t = ready(Task::received(PHONE, ID, "file.inspect", 1, 1, body, 100));
        store.write(|c| create(c, &t)).unwrap();
        // A duplicate submission records nothing.
        assert!(store.write(|c| create(c, &t)).is_err());
        store
            .write(|c| {
                record(c, PHONE, ID, &Event::Approved, 110)?;
                record(c, PHONE, ID, &Event::Started, 120)
            })
            .unwrap();
        let saved = store.read(|c| task(c, PHONE, ID)).unwrap().unwrap();
        assert_eq!(saved.state, TaskState::Running);
        assert_eq!(saved.body, t.body);
        assert_eq!(saved.changed_ms, 120);
        let events: Vec<Event> = store
            .read(|c| journal(c, PHONE, ID))
            .unwrap()
            .into_iter()
            .map(|e| e.event)
            .collect();
        assert_eq!(events, [Event::Received, Event::Approved, Event::Started]);
        assert_eq!(store.read(|c| tasks(c, Role::Worker)).unwrap().len(), 1);
        assert!(store
            .read(|c| tasks(c, Role::Requester))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_refused_event_saves_nothing() {
        let store = Store::in_memory();
        store.write(|c| create(c, &worker_task())).unwrap();
        assert!(store
            .write(|c| record(c, PHONE, ID, &Event::Started, 110))
            .is_err());
        assert!(store
            .write(|c| record(c, PHONE, "ff".repeat(16).as_str(), &Event::Approved, 110))
            .is_err());
        let saved = store.read(|c| task(c, PHONE, ID)).unwrap().unwrap();
        assert_eq!(saved.state, TaskState::AwaitingApproval);
        assert_eq!(store.read(|c| journal(c, PHONE, ID)).unwrap().len(), 1);
    }

    #[test]
    fn progress_is_coalesced_to_one_row_per_ten_seconds() {
        let store = Store::in_memory();
        store.write(|c| create(c, &worker_task())).unwrap();
        store
            .write(|c| {
                record(c, PHONE, ID, &Event::Queued, 100)?;
                record(c, PHONE, ID, &Event::Started, 100)?;
                for (at, done) in [
                    (1_000, 1),
                    (5_000, 2),
                    (10_999, 3),
                    (11_000, 4),
                    (12_000, 5),
                ] {
                    record(c, PHONE, ID, &Event::Progress { done, total: 9 }, at)?;
                }
                Ok(())
            })
            .unwrap();
        let progress: Vec<(i64, Event)> = store
            .read(|c| journal(c, PHONE, ID))
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.event, Event::Progress { .. }))
            .map(|e| (e.at_ms, e.event))
            .collect();
        assert_eq!(
            progress,
            [
                (1_000, Event::Progress { done: 3, total: 9 }),
                (11_000, Event::Progress { done: 5, total: 9 }),
            ]
        );
    }

    #[test]
    fn a_task_running_at_shutdown_is_interrupted_never_rerun() {
        let store = Store::in_memory();
        let other = "ffeeddccbbaa99887766554433221100";
        store
            .write(|c| {
                create(c, &worker_task())?;
                record(c, PHONE, ID, &Event::Queued, 100)?;
                record(c, PHONE, ID, &Event::Started, 110)?;
                create(
                    c,
                    &ready(Task::received(
                        PHONE,
                        other,
                        "file.inspect",
                        1,
                        1,
                        TaskBody::default(),
                        105,
                    )),
                )?;
                record(c, PHONE, other, &Event::Queued, 106)
            })
            .unwrap();
        let stopped = store.write(|c| interrupt_unfinished(c, 500)).unwrap();
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0].id, ID);
        assert_eq!(stopped[0].state, TaskState::Interrupted);
        // The queued one is left to run; the interrupted one only by a retry.
        let saved = store.read(|c| task(c, PHONE, other)).unwrap().unwrap();
        assert_eq!(saved.state, TaskState::Queued);
        let journal = store.read(|c| journal(c, PHONE, ID)).unwrap();
        assert_eq!(journal.last().unwrap().event, Event::Interrupted);
        assert!(store
            .write(|c| interrupt_unfinished(c, 600))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn retry_events_carry_their_attempt() {
        let store = Store::in_memory();
        store
            .write(|c| {
                create(c, &worker_task())?;
                record(c, PHONE, ID, &Event::Queued, 100)?;
                record(c, PHONE, ID, &Event::Started, 110)?;
                record(c, PHONE, ID, &Event::Interrupted, 120)?;
                record(c, PHONE, ID, &Event::Retry { attempt: 2 }, 130)?;
                record(c, PHONE, ID, &Event::InputsReady, 135)?;
                record(c, PHONE, ID, &Event::Approved, 140)
            })
            .unwrap();
        let attempts: Vec<u32> = store
            .read(|c| journal(c, PHONE, ID))
            .unwrap()
            .iter()
            .map(|e| e.attempt)
            .collect();
        assert_eq!(attempts, [1, 1, 1, 1, 2, 2, 2]);
    }

    fn receipt(attempt: u32) -> Task {
        Task::received(
            PHONE,
            ID,
            "file.inspect",
            1,
            attempt,
            TaskBody::default(),
            100,
        )
    }

    fn events(store: &Store) -> Vec<Event> {
        store
            .read(|c| journal(c, PHONE, ID))
            .unwrap()
            .into_iter()
            .map(|e| e.event)
            .collect()
    }

    #[test]
    fn a_worker_killed_between_receipt_and_inputs_carries_on_or_fails_cleanly() {
        let store = Store::in_memory();
        let first = store.write(|c| arrive(c, &receipt(1))).unwrap();
        assert!(matches!(first, Arrival::New(_)));
        // The worker stops here. On startup the receipt is still there,
        // and a task that was running is unaffected by it.
        assert_eq!(store.read(receipts).unwrap().len(), 1);
        assert!(store
            .write(|c| interrupt_unfinished(c, 200))
            .unwrap()
            .is_empty());
        // The requester's outbox sends the submission again: carry on.
        let again = store.write(|c| arrive(c, &receipt(1))).unwrap();
        assert!(matches!(again, Arrival::Resume(_)));
        // Asked meanwhile, it is never "not known".
        assert_eq!(
            store
                .write(|c| status(c, PHONE, ID, 1, Ask::Reconcile, 210))
                .unwrap(),
            Status::Known {
                state: TaskState::Receiving,
                attempt: 1
            }
        );
        // The inputs can't be had: it ends Failed, which can be retried.
        let t = store
            .write(|c| record(c, PHONE, ID, &Event::InputsUnavailable, 220))
            .unwrap();
        assert_eq!(t.state, TaskState::Failed);
        assert_eq!(t.body.failure, Some(Failure::InputUnavailable));
        assert!(t.state.can_retry());
        assert!(store.read(receipts).unwrap().is_empty());
    }

    #[test]
    fn a_lost_done_never_records_or_runs_a_task_twice() {
        let store = Store::in_memory();
        store
            .write(|c| {
                arrive(c, &receipt(1))?;
                record(c, PHONE, ID, &Event::InputsReady, 110)?;
                record(c, PHONE, ID, &Event::Queued, 110)?;
                record(c, PHONE, ID, &Event::Started, 120)
            })
            .unwrap();
        let before = events(&store);
        // Done was lost: the same submission arrives again.
        let again = store.write(|c| arrive(c, &receipt(1))).unwrap();
        let Arrival::Known(t) = again else {
            panic!("{again:?}")
        };
        assert_eq!(t.state, TaskState::Running);
        assert_eq!(events(&store), before, "nothing written, nothing started");
        assert_eq!(before.iter().filter(|e| **e == Event::Started).count(), 1);
    }

    #[test]
    fn a_late_receiving_answer_never_moves_a_requester_back() {
        let mut t = Task::draft(PHONE, LAPTOP, "file.inspect", 1, TaskBody::default(), 100);
        run(
            &mut t,
            &[
                Event::Submitted,
                Event::Seen {
                    state: TaskState::AwaitingApproval,
                },
                // An answer sent before approval was asked, arriving late.
                Event::Seen {
                    state: TaskState::Receiving,
                },
            ],
        );
        assert_eq!(t.state, TaskState::AwaitingApproval);
        run(
            &mut t,
            &[
                Event::Seen {
                    state: TaskState::Running,
                },
                Event::Seen {
                    state: TaskState::Queued,
                },
                Event::Seen {
                    state: TaskState::AwaitingApproval,
                },
            ],
        );
        assert_eq!(t.state, TaskState::Running);
    }

    #[test]
    fn a_requester_never_takes_not_known_as_its_state() {
        let mut t = Task::draft(PHONE, LAPTOP, "file.inspect", 1, TaskBody::default(), 100);
        run(&mut t, &[Event::Submitted, Event::OutcomeUnknown]);
        assert!(t
            .apply(
                &Event::Seen {
                    state: TaskState::NotKnown
                },
                300
            )
            .is_err());
        assert_eq!(t.state, TaskState::OutcomeUnknown);
        // Only the dedicated event turns it into Expired.
        run(&mut t, &[Event::NotKnown]);
        assert_eq!(t.state, TaskState::Expired);
    }

    #[test]
    fn a_status_check_never_fences_a_submission_on_its_way() {
        let store = Store::in_memory();
        // Asked while the submission is still in the requester's outbox.
        assert_eq!(
            store
                .write(|c| status(c, PHONE, ID, 1, Ask::Check, 100))
                .unwrap(),
            Status::NotKnown
        );
        assert_eq!(store.read(|c| task(c, PHONE, ID)).unwrap(), None);
        // It arrives: taken, not refused.
        assert!(matches!(
            store.write(|c| arrive(c, &receipt(1))).unwrap(),
            Arrival::New(_)
        ));
        // Asked once it is recorded, either way: its state, nothing new.
        for ask in [Ask::Check, Ask::Reconcile] {
            assert_eq!(
                store.write(|c| status(c, PHONE, ID, 1, ask, 110)).unwrap(),
                Status::Known {
                    state: TaskState::Receiving,
                    attempt: 1
                }
            );
        }
    }

    #[test]
    fn a_tombstone_takes_only_the_very_next_attempt() {
        for skipped in [3, 10, 100] {
            let store = Store::in_memory();
            store
                .write(|c| status(c, PHONE, ID, 1, Ask::Reconcile, 100))
                .unwrap();
            assert_eq!(
                store.write(|c| arrive(c, &receipt(skipped))).unwrap(),
                Arrival::Refused,
                "attempt {skipped}"
            );
            assert_eq!(
                store.read(|c| task(c, PHONE, ID)).unwrap().unwrap().state,
                TaskState::NotKnown,
                "the tombstone stays"
            );
            assert!(matches!(
                store.write(|c| arrive(c, &receipt(2))).unwrap(),
                Arrival::New(ref t) if t.attempt == 2
            ));
        }
    }

    #[test]
    fn a_malformed_submission_never_replaces_anything() {
        let store = Store::in_memory();
        store
            .write(|c| status(c, PHONE, ID, 1, Ask::Reconcile, 100))
            .unwrap();
        let mut bad = Vec::new();
        let mut t = receipt(2);
        t.capability = String::new();
        bad.push(t);
        let mut t = receipt(2);
        t.version = 0;
        bad.push(t);
        let mut t = receipt(2);
        t.state = TaskState::Completed;
        bad.push(t);
        let mut t = receipt(2);
        t.role = Role::Requester;
        bad.push(t);
        let mut t = receipt(2);
        t.peer = LAPTOP.into();
        bad.push(t);
        let mut t = receipt(2);
        t.id = "not-an-id".into();
        bad.push(t);
        let mut t = receipt(0);
        t.attempt = 0;
        bad.push(t);
        for t in bad {
            assert!(store.write(|c| arrive(c, &t)).is_err(), "{t:?} was taken");
        }
        let kept = store.read(|c| task(c, PHONE, ID)).unwrap().unwrap();
        assert_eq!((kept.state, kept.attempt), (TaskState::NotKnown, 1));
    }

    #[test]
    fn not_known_is_true_and_fences_a_late_submission() {
        let store = Store::in_memory();
        assert_eq!(
            store
                .write(|c| status(c, PHONE, ID, 1, Ask::Reconcile, 100))
                .unwrap(),
            Status::NotKnown
        );
        // The original arrives late: refused, so it can't run beside a
        // retry.
        assert_eq!(
            store.write(|c| arrive(c, &receipt(1))).unwrap(),
            Arrival::Refused
        );
        // Asked again, the tombstone answers.
        assert_eq!(
            store
                .write(|c| status(c, PHONE, ID, 1, Ask::Reconcile, 110))
                .unwrap(),
            Status::Known {
                state: TaskState::NotKnown,
                attempt: 1
            }
        );
        // The retry is the next attempt, a fresh submission: accepted.
        let retry = store.write(|c| arrive(c, &receipt(2))).unwrap();
        assert!(matches!(retry, Arrival::New(ref t) if t.attempt == 2));
        assert_eq!(
            store.read(|c| task(c, PHONE, ID)).unwrap().unwrap().state,
            TaskState::Receiving
        );
    }

    #[test]
    fn tombstones_outlive_purging_and_only_clearing_history_ends_them() {
        let store = Store::in_memory();
        let mut body = TaskBody::default();
        body.outputs.push(Artifact {
            hash: "cd".repeat(32),
            name: "report.json".into(),
            size: 9,
            kind: "report".into(),
        });
        store
            .write(|c| {
                arrive(
                    c,
                    &Task::received(PHONE, ID, "file.inspect", 1, 1, body.clone(), 100),
                )?;
                record(c, PHONE, ID, &Event::InputsReady, 101)?;
                record(c, PHONE, ID, &Event::Queued, 102)?;
                record(c, PHONE, ID, &Event::Started, 103)?;
                record(
                    c,
                    PHONE,
                    ID,
                    &Event::Finished {
                        outcome: Outcome::Completed,
                    },
                    104,
                )?;
                record(c, PHONE, ID, &Event::ResultDelivered, 105)?;
                purge(c, PHONE, ID, 106)
            })
            .unwrap();
        let kept = store.read(|c| task(c, PHONE, ID)).unwrap().unwrap();
        assert_eq!(kept.state, TaskState::Completed);
        assert_eq!(kept.body, TaskBody::default(), "contents gone");
        // Whatever happened to trust since, it still says Completed: a
        // device trusted again can't be told "not known" and retry it.
        assert_eq!(
            store
                .write(|c| status(c, PHONE, ID, 1, Ask::Reconcile, 200))
                .unwrap(),
            Status::Known {
                state: TaskState::Completed,
                attempt: 1
            }
        );
        assert_eq!(
            store.write(|c| arrive(c, &receipt(1))).unwrap(),
            Arrival::Known(kept)
        );

        // The person clears history for the phone: from then on the
        // answer is "no history", never "not known".
        store.write(|c| clear_history(c, PHONE, 300)).unwrap();
        assert_eq!(store.read(|c| task(c, PHONE, ID)).unwrap(), None);
        assert!(events(&store).is_empty());
        for id in [ID, "ffeeddccbbaa99887766554433221100"] {
            assert_eq!(
                store
                    .write(|c| status(c, PHONE, id, 1, Ask::Reconcile, 310))
                    .unwrap(),
                Status::NoHistory
            );
        }
        // Another requester's answers are unaffected.
        assert_eq!(
            store
                .write(|c| status(c, LAPTOP, ID, 1, Ask::Reconcile, 320))
                .unwrap(),
            Status::NotKnown
        );
    }

    #[test]
    fn a_retry_after_the_inputs_went_fails_at_once() {
        let store = Store::in_memory();
        store
            .write(|c| {
                arrive(c, &receipt(1))?;
                record(c, PHONE, ID, &Event::InputsReady, 101)?;
                record(c, PHONE, ID, &Event::Queued, 102)?;
                record(c, PHONE, ID, &Event::Started, 103)?;
                record(
                    c,
                    PHONE,
                    ID,
                    &Event::Finished {
                        outcome: Outcome::Failed {
                            failure: Failure::TimedOut,
                        },
                    },
                    104,
                )?;
                record(c, PHONE, ID, &Event::ResultDelivered, 105)?;
                // Seven days on: the kept inputs go.
                record(c, PHONE, ID, &Event::InputsReleased, 700)?;
                record(c, PHONE, ID, &Event::Retry { attempt: 2 }, 800)
            })
            .unwrap();
        // Neither side has the inputs now: attempt 2 fails before
        // approval, and nothing is left waiting.
        let t = store
            .write(|c| record(c, PHONE, ID, &Event::InputsUnavailable, 810))
            .unwrap();
        assert_eq!((t.state, t.attempt), (TaskState::Failed, 2));
        assert_eq!(t.body.failure, Some(Failure::InputUnavailable));
        assert!(!events(&store).contains(&Event::Approved));
    }

    #[test]
    fn events_are_pinned_json_and_hold_no_content() {
        // The journal's wording is stored, so it's pinned.
        let cases = [
            (Event::Received, r#"{"event":"received"}"#),
            (
                Event::Progress { done: 1, total: 4 },
                r#"{"event":"progress","done":1,"total":4}"#,
            ),
            (
                Event::Finished {
                    outcome: Outcome::Failed {
                        failure: Failure::WorkerFailed {
                            detail: "exit 2".into(),
                        },
                    },
                },
                r#"{"event":"finished","outcome":{"failed":{"failure":{"worker_failed":{"detail":"exit 2"}}}}}"#,
            ),
            (
                Event::Retry { attempt: 2 },
                r#"{"event":"retry","attempt":2}"#,
            ),
            (
                Event::Seen {
                    state: TaskState::AwaitingApproval,
                },
                r#"{"event":"seen","state":"awaiting_approval"}"#,
            ),
        ];
        for (event, text) in cases {
            assert_eq!(json(&event).unwrap(), text);
            assert_eq!(parse::<Event>(text).unwrap(), event);
        }
    }
}
