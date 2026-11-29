# Execution model: tasks, their lifecycle, and the scheduler

Subsystem D of the [overview](overview.md). The detailed design is the
Workshop specification (`relay-workshop.md`, ixOS PR #505), with the task
record, journal and state machine built in PR #510. This page is the
summary that fits it into Relay as a whole; where the two differ, the
specification wins until this page is updated.

## A task

| Field | Meaning |
|---|---|
| `task_id` | Unique, chosen by the requester; with the requester's endpoint id (the origin, taken from the connection) it is the task's key everywhere |
| capability and version | The explicit execution requirement: a named built-in worker such as `file.inspect` v1 |
| params | Validated against the capability's descriptor; never a command line, never a path on the worker |
| budget | Time, CPU share, memory, input and output size; the worker enforces the smaller of this and its own limits ([resource model](resource-model.md)) |
| inputs | Blobs sent by the requester, verified by hash |
| outputs | Files the worker produces, returned as blobs |
| permission | A `work:<capability>` grant on the worker for the requester; each task approved on the worker unless the grant is `:auto` |
| attempt | 1, then n+1 for each explicit retry |
| state and journal | Below |

## Lifecycle

```
Draft ──▶ Submitted ──▶ AwaitingApproval ──▶ Queued ──▶ Running ──▶ Completed
              │               │                 │          ├──▶ Failed
              ▼               ▼                 ▼          ├──▶ Cancelled
       OutcomeUnknown      Declined          Expired       └──▶ Interrupted
       (requester only)
```

The rules that make it dependable (M4):

- The worker writes `started` to its journal before calling the worker;
  a task found Running after a crash becomes **Interrupted** and is
  **never run again by itself**. Retrying is the owner's explicit choice,
  as attempt n+1.
- **Two identities.** The task is (origin, `task_id`); each run of it is
  an attempt, (origin, `task_id`, `attempt`). A delivered submission
  creates attempt 1 only if the worker has never seen that (origin,
  `task_id`); delivering it again changes nothing. Attempt n+1 starts only
  from an explicit retry item that names it, accepted only once attempt n
  is final on the worker; a retry delivered twice is ignored the same way.
  So no attempt ever starts twice, and a new attempt needs the owner's
  retry.
- A requester that can't tell what happened records **OutcomeUnknown**,
  never Expired, and never retries from it; only the worker's answer
  moves it on.
- Delivered is not completed: submissions and results travel through the
  outbox (durable, retried with backoff); progress is live only.
- Cancellation is a stop flag the worker checks between bounded steps (a
  built-in worker stops within a second); a child process is killed with
  its process group. A task is recorded Cancelled only once it has
  actually stopped.

## Executing

Only **built-in workers** at first: reviewed Rust code with no path
parameters, reading only its work room's `in/` and writing only `out/`
(`work/<origin>/<task>/<attempt>/`). The first is `file.inspect`: a
document in, a report out. No remote shell, no arbitrary code. Workers
that run a tool come later, and only under a real boundary (a dedicated
user or bubblewrap, a cleared environment, limits, no access to Relay's
data); without one, they aren't offered.

## The scheduler

Deliberately simple, and the same steps whether the owner picks the
device or Relay does:

1. Receive a task.
2. Check permissions: the requester's grant on each candidate.
3. Identify compatible devices: they offer the capability and version.
4. Select an available one: online, accepting work, within limits. At
   first the owner chooses from that list; picking automatically is "the
   first that fits", added only after M3 works with a manual choice.
5. Dispatch it (submission through the outbox).
6. Collect its result.
7. Record completion or failure, on both sides.

One task at a time per worker. No multi-node scheduling, no splitting a
task across devices, no queue-wide optimisation.

## The first demonstration (M3)

Device A (the owner's main computer) submits "process a text document" to
device B (a second computer offering 5% CPU). B approves it (or holds an
`:auto` grant), runs it within its enforced limit, and returns the report.
Both show the same task with the same final state. B's owner can stop it
at any point. Then the failure cases: A goes offline mid-task (the result
waits for A), B restarts mid-task (Interrupted, not re-run), the grant is
revoked mid-task (Cancelled).
