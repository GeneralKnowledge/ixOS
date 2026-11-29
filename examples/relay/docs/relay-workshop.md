# Relay Workshop: moving work between your devices

Status: W0 specification, 2026-11-29. Proposed; nothing here is built
yet. Reuben's specification of 2026-11-29 is the basis, checked here
against the code on main (`relay/device/1`, the outbox, `relay.db`, N5
grants, `relay ask` and `relay serve-ai`). Where the code changed a
detail, the section says so.

Workshop is an **experimental N8 track** ([network
architecture](relay-network-architecture.md), "Continuity and
cooperation"). It doesn't replace Relay's roadmap and doesn't settle the
computing-platform hypothesis in [relay-computing.md](relay-computing.md):
under the [open-ended design
principles](relay-open-ended-design-principles.md) it becomes a
commitment only when W1 to W3 show it in practical use.

## The decisions this rests on

Reuben, 2026-11-29:

1. **Both offload and share.** A device can hand work to another (offload)
   and can offer a named service or resource to others (share).
2. **Your own devices first.** W1 to W7 are for the person's own trusted
   devices only. Trusted people's devices are W8, an evaluation, and an
   open network of resource providers only if practice justifies it.
3. **Linux first, iPhone as the controller.** The iPhone submits,
   approves, watches and collects; it doesn't run work.
4. **A deterministic worker before AI.** `file.inspect` proves the whole
   lifecycle; then the existing AI service becomes a worker.
5. **Manual device choice before any scheduler.**
6. **No arbitrary remote shell, no distributed GPU memory, no automatic
   scheduler at first.**
7. **A delivered task is not a completed task.** Delivery and execution
   are tracked separately, and a dropped connection never runs a task
   twice.

## What Workshop is

> Make it possible for one of your devices to ask another of your devices
> to do useful work, safely and reliably, and get the result back.

File transfer says "send this to my other device". Workshop says "this
device has a job it can't or shouldn't do itself: hand it to a trusted
device that can, and bring the result back". The flow:

1. **Discover:** which of my devices are available, and what they can do.
2. **Delegate:** send a task with the files or context it needs.
3. **Execute:** the receiving device runs it in an explicitly authorised
   environment.
4. **Return:** results, files, a report and the status come back.
5. **Review:** the person inspects the result and decides what to keep,
   share or run next.

Relay is the coordination layer. The devices keep running their own
software and keep control of their resources.

**Not:** a remote shell, a remote desktop, a distributed operating
system, pooled RAM or GPU memory, process migration, a public compute
marketplace, a plugin marketplace, a mandatory cloud coordinator, or a
new identity system. Any of these is reconsidered only when a real use
needs it.

### Principles

1. **Owner-controlled.** Each device decides what it offers and to whom.
2. **Capability-based.** Access is to named operations, never to a machine.
3. **Local-first.** Work between nearby devices never needs Relay's
   servers (Private mode works as it does for messages).
4. **Reliable.** Tasks and results survive disconnections and restarts.
5. **Composable.** Capabilities combine into larger jobs (W6).
6. **Observable.** The person can see what runs, where, for whom, and
   what it uses.
7. **Reversible.** A worker or the work protocol can be replaced without
   touching Relay's foundations.

## Built from what exists

The constraint of 2026-11-21 holds: no feature gets its own transport,
identity, permission system or delivery queue. Workshop adds a task
record and a journal; everything else is reused.

| Need | Reused | Where today |
|---|---|---|
| Identity | The device's iroh key | `node.rs` |
| Who may connect | The trusted-device list; revoked stays refused | `trust.rs` |
| Who may use what | N5 grants by name, `SavedDevice::grants` | `trust.rs`, `capability.rs` |
| Own device or someone else's | `SavedDevice::person`: set means a person's device. Unset means only "not labelled as someone else's", not proof of ownership, so W1 adds `SavedDevice::mine`, which only the person sets (see Permissions, rule 1) | `trust.rs` |
| Finding and reaching a device | The resolver (Bonjour, Tailscale, pkarr, relay in Hybrid only) | `resolver.rs` |
| Durable delivery | The one outbox: stable ids, retries, in order per device, receiver drops duplicates (45 days) | `outbox.rs` |
| Inputs and outputs | iroh-blobs: resumable, verified by BLAKE3, offered to one endpoint only | `node.rs`, `code_send.rs` |
| Durable state | `relay.db`, changed in transactions | `store.rs` |
| A request answered by another device's worker | `Ask` on `relay/device/1`, `relay serve-ai` | `device.rs`, `bin/relay.rs` |
| Logging | `forge_runtime::logging`, counts only, never content | everywhere |

New: a `workshop` module in `examples/relay/rust/src/` (catalog, task
record and journal, the protocol, workers), a schema step in `store.rs`,
and `relay work …` commands. It stays inside relay-core until real
boundaries justify more (Rule 13 of AGENTS.md also keeps it out of a
separate app: apps can't depend on each other).

## Concepts

| Concept | Meaning | In the code |
|---|---|---|
| Node | A Relay device taking part | A trusted `SavedDevice`; this device |
| Resource | Something a node owns or can make available: a folder, a model, CPU, a tool | Declared by the worker device's person; W1 reports it, W5 grants it |
| Capability | A named, versioned operation a node offers, such as `file.inspect` v1 | `workshop::Descriptor` |
| Grant | Permission for one device to use one capability | A name in `SavedDevice::grants`, `work:file.inspect` |
| Task | A request to perform one operation once | A row in `work_tasks`, on both devices |
| Artifact | An input, intermediate file or result | A BLAKE3 hash plus name, size and kind; the bytes are blobs |
| Worker | The local code that implements a capability | `workshop::Worker` |
| Workflow | Related tasks with dependencies | W6 only: a parent task |

## Capabilities

A capability names the operation, not the tool behind it: `media.transcode`
can be FFmpeg today and something else later.

| Capability | What | Stage |
|---|---|---|
| `file.inspect` | Hash a file, read its type and metadata, return a structured report | W3, the first worker |
| `ai.inference` | Run one request against a model on the worker | W4, from `relay serve-ai` |
| `media.transcode` | Convert or compress media with a fixed preset | W5 |
| `document.process` | Extract, classify or transform documents | W5 |
| `build.execute` | Build and test an authorised project | W5 |
| `storage.read`, `storage.write` | Read or write an approved folder | W5 |

### The descriptor

What a worker device says about one capability (W1). Every field is the
worker's own claim; nothing is granted because it is there.

```rust
struct Descriptor {
    name: String,          // "file.inspect"
    version: u16,          // the contract version, 1
    summary: String,       // for people: "Hashes and describes a file"
    inputs: InputSpec,     // how many artifacts, which kinds, max bytes each
    params: Vec<Param>,    // named, typed, bounded; validated before a task is accepted
    outputs: OutputSpec,   // which artifacts come back, max bytes in total
    limits: Limits,        // max run time, and memory and CPU where enforced
    cancel: CancelKind,    // Immediate (stops within a second) or AtStep
    worker: String,        // the implementation and its version, "relay-core 0.1 / builtin"
}
```

The catalog entry that carries a descriptor to an asker also says how that
asker's tasks are approved (each task, or automatic), since that depends
on the asker, not the capability. The failure modes are a closed list
shared by every capability (see "Failures"), so they aren't repeated per
descriptor. As built in W1: `workshop.rs`.

**Versioning.** A contract that changes incompatibly takes the next
version, and a worker offers each version it can run. A task names a
version; a worker that doesn't run that version refuses it with
`UnsupportedVersion` rather than guessing. Unknown capability names never
grant anything (as today: `Capability::from_name` returns `None`, and the
name is kept and ignored).

## Permissions

Grants stay N5's list of names on the device record, so Workshop needs no
new permission system and no migration for grants. From the code:
`Capability` is today a fixed enum (`Sites`). W1 adds names with a
parameter (`work:<capability>`), parsed in `capability.rs`, with the same
rule that a name this version doesn't parse grants nothing.

Reuben's permission levels, mapped to the smallest set that W1 to W3 need:

| Level | In W1 to W3 | Grant name |
|---|---|---|
| Discover | Comes with Request: a device sees a capability only if it may use it (N5 rule 4) | `work:<capability>` |
| Request | Submit tasks; each waits for the worker's person to approve it | `work:<capability>` |
| Request without asking | Tasks run once accepted | `work:<capability>:auto` |
| Read inputs | Only what the asker sends with the task. W3 reads nothing else on the worker | none needed |
| Write outputs | Results go back to the asker only, never into the worker's folders | none needed |
| Persistent access | A named folder or service across tasks: W5 (`storage.read`) | `folder:<name>`, later |
| Administer | Only the worker's own person, locally. Never granted to another device | none, never remote |

Rules, in addition to N5's six:

1. **Own devices only until W8, marked as such.** An unlabelled device is
   not proven to be the person's own: a device trusted from a word code
   could be anyone's, and Relay has no ownership proof until My Devices'
   signed list (N1). So a device gets a `work:` grant only once the person
   has **marked it as one of theirs** (`SavedDevice::mine`, `relay mine
   <device> on`, or "This is my device" in the app). The mark is enforced
   in Rust, not by a warning: `set_work_grant` refuses an unmarked device
   (`NotMine`) and `work_level` gives nothing to one, so a grant saved
   without the mark grants nothing. The mark is off when a device is
   trusted; marking a device as a person's, revoking, forgetting or
   trusting it again clear it; unmarking takes its work grants away. A
   device whose `person` is set can't be marked, and a request from one
   is refused. (N5 lets a person's device be granted Sites; Workshop
   doesn't, by Reuben's decision of 2026-11-29, and he asked the same day
   for the explicit mark over relying on the grant alone.) When N1's
   signed device list exists, the mark comes from it.
2. **Approval by default.** A new grant is `work:<capability>`: every task
   waits on the worker until its person approves it there (CLI, or the
   device screen on a future worker app). `:auto` is a separate, deliberate
   switch.
3. **Checked where it is used,** at each step: when the task arrives, when
   it is approved, just before it starts, and every 250 ms while it runs.
   A grant taken away or a device revoked stops running work within a
   second and refuses everything new (see "Revocation").
4. **A grant is never inherited.** Revoking, forgetting or re-trusting a
   device clears its `work:` grants with the rest (as N5 rule 6 already
   does for every name in the list).

## Tasks

A task is a durable request with its own id, separate from any outbox
delivery id. A delivery can succeed while its task fails; a task can
complete while its requester is offline.

| Field | Description |
|---|---|
| `task_id` | 16 random bytes from the requester. The worker keys it by (requester endpoint, `task_id`), so one device can't collide with another's |
| `origin` | The requester's endpoint id (from the authenticated connection, never from the message) |
| `worker` | The worker's endpoint id |
| `capability`, `version` | What to run |
| `inputs` | Artifact references: hash, name, size, kind. No bytes in the message |
| `params` | Validated against the descriptor before the task is accepted |
| `limits` | What the requester asks for; the worker uses the smaller of this and its own |
| `deadline` | Optional: a task not started by then ends Expired |
| `created_ms` | On the requester |
| `state` | Below |
| `attempt` | 1, then +1 for each explicit retry |
| `outputs` | Artifact references, once completed |
| `journal` | What happened, as events (below) |

Priority is left out until W7 needs it: a worker runs its tasks one at a
time, oldest first.

### States

```
Draft ──▶ Submitted ──▶ AwaitingApproval ──▶ Queued ──▶ Running ──▶ Completed
              │               │                 │          │
              ▼               ▼                 ▼          ├──▶ Failed
       OutcomeUnknown      Declined          Expired       ├──▶ Cancelled
       (requester only)                                    └──▶ Interrupted
```

| State | Where it is decided | Meaning |
|---|---|---|
| Draft | Requester | Being put together; nothing sent |
| Submitted | Requester | In the outbox, not yet acknowledged by the worker |
| Receiving | Worker | A receipt: the submission arrived and its inputs are being fetched. Never answered as NotKnown |
| AwaitingApproval | Worker | Recorded on the worker; its person hasn't approved |
| Queued | Worker | Approved (or automatic), waiting its turn |
| Running | Worker | Started: the journal says `started` before the worker is called |
| Completed | Worker | Finished; outputs stored on the worker and on their way back |
| Failed | Worker | Ended with a failure from the closed list |
| Declined | Worker | Its person said no, or the task was refused on arrival (no grant, unknown version, bad params) |
| Cancelled | Worker | Stopped on request, or because the grant or trust went |
| Expired | Worker | Not started by its deadline. The requester shows Expired only when the worker says so, or says it never heard of the task (see Reconciling) |
| OutcomeUnknown | Requester | The requester can't tell what happened: the outbox gave up on the submission (30 days), or the worker was revoked or forgotten before it answered. The worker may have it, may be running it, or may have finished it. **Not final, and never retried:** only an answer from the worker moves it on |
| Interrupted | Worker | Was Running when the worker stopped (crash, power, quit). Not known to have finished; **never run again by itself** |

Paused is reserved for long jobs (W4/W5) and not built in W2.

Completed, Failed, Declined, Cancelled, Expired and Interrupted are final
for an attempt; OutcomeUnknown is not. On the requester, a final task with outputs that have
arrived is **Ready to review**; the person's review (keep, save, share,
run next) is local and needs no protocol.

### Running once

The outbox drops duplicate deliveries; that isn't enough for execution,
so the worker keeps an **execution journal** in `relay.db`:

1. On arrival the worker first looks up (origin, `task_id`): a task or a
   tombstone goes straight to rule 2, and no input is fetched for it,
   since the requester may have released its inputs after an earlier
   Done. A receipt (below) means an earlier delivery of the same
   submission was cut off before Done, so the requester still holds the
   inputs: the worker carries on fetching them. For a new one, before
   fetching anything, the worker writes a **receipt**: the task's full row
   from the submission's own fields (role, peer, capability, version,
   attempt, the input references, the times) in state `receiving`, so from
   then on it never answers NotKnown for it (see Reconciling). On startup,
   the worker carries on fetching every receipt whose requester is still
   trusted and granted; a receipt whose requester is revoked, forgotten or
   no longer granted ends **Cancelled (revoked)**, as its waiting tasks do
   (see Revocation), and a receipt whose fetch can't finish for another
   reason (the inputs refused, or the delivery ended) ends Failed
   (`InputUnavailable`); both are final states the person may retry from,
   and both results are queued like any other. A receipt never stays
   `receiving` once its fetch can't go on. It then fetches and
   verifies the inputs, as it does a file today, and turns the receipt
   into the task (AwaitingApproval or Queued) with its first event in the
   same transaction that remembers the delivery id. A fetch that fails for
   good turns it into Failed (`InputUnavailable`) instead, and that result
   is queued; a receipt is never deleted. Only then is the
   delivery answered Done. So Done means "recorded": the task's row and
   its first outcome are committed, and a task waiting for approval or
   queued has its inputs here and never loses them. After a fetch that
   failed for good, Done carries no input guarantee: the task is Failed
   (`InputUnavailable`) and its result is on its way. Either way the
   requester can release its hold on the inputs at Done, because a retry
   offers them again when the requester still has the same bytes, and
   otherwise ends at once as Failed (`InputUnavailable`) (Inputs kept for
   a retry, rules 2 and 3).
2. A submission whose (origin, `task_id`) is already known writes nothing
   and answers with the task's current state: queued or running, its
   state; completed, its result (sent again if asked) while the outputs
   are kept, and after that "Completed, outputs no longer kept here"
   (state only); failed, its failure. **It never starts the task
   again.**
3. `started` is committed before the worker is called, and `finished`
   (with the outcome) after it returns, in the transaction that stores the
   outputs and queues the result.
4. On startup, any task with `started` and no `finished` becomes
   **Interrupted**, and its result (state only) is queued to the requester.
   Nothing runs it again.
5. A **retry** is explicit: the requester asks for attempt n+1 of a task
   whose attempt n the **worker** has said is Failed, Cancelled,
   Interrupted or Expired. Never from Submitted or OutcomeUnknown, and
   never from Completed: while attempt n might still be waiting, running
   or done, there is no retry. The worker checks the same against its own
   record and refuses a `WorkRetry` for an attempt it holds as not final
   or Completed. It accepts only exactly n+1, and approval applies again.
   Each attempt has its own events. Inputs for a retry: see below.

Exactly-once **execution** can't be promised for work with side effects
outside the worker's directory, and Workshop says so in the CLI and the
app. `file.inspect` has none (it only reads its scratch copy and writes a
report), so for it the guarantee is exact. Workers with outside effects
(W5) declare themselves not idempotent, and the app warns before a retry.

### Reconciling: when the requester can't tell

A lost acknowledgement doesn't make a task run twice: the outbox sends the
submission again, the worker finds (origin, `task_id`) already recorded
and answers with its state (rule 2). The case left is the requester giving
up without an answer: the outbox ends a delivery after 30 days, or the
worker is revoked or forgotten first. The requester then can't know
whether the worker recorded the task, so it records **OutcomeUnknown**,
never Expired, and never offers a retry from it.

It asks `TaskStatusAsk` for each OutcomeUnknown and open task whenever
the worker is reachable (on `relay listen`, on reconnect, and on `relay
work status`). Each task in the ask says whether it is a
**reconciliation**: only a task that is OutcomeUnknown on the requester
(its delivery has ended) is asked as one; an open task still in the
outbox is an ordinary status check. For each, as **one atomic
check-and-write** on (origin, `task_id`) (a single `relay.db`
transaction, which also orders it against the receipt a `WorkSubmit`
writes), the worker answers one of:

- its state for that (origin, `task_id`), `Receiving` while it is still
  fetching the inputs (a receipt), and for a final one its result is
  queued again while it is kept;
- **NotKnown**: it has no record, no receipt and no tombstone of that
  task, and has never cleared its history for that requester. For a
  reconciliation, the worker writes a tombstone for that (origin,
  `task_id`) marked `not_known` in the same transaction as the lookup,
  and the answer is sent only once it has committed: a late `WorkSubmit`
  for the attempt it answered about is refused from then on, so the
  original can never run beside a retry. An ordinary status check writes
  nothing, so it never fences a submission still on its way.
  The requester acts on NotKnown only for a task that is OutcomeUnknown,
  that is, after its own delivery has ended; for a task still Submitted it
  ignores the answer (its submission may simply not have arrived yet).
  Only this answer lets the requester record Expired, and only then may
  the person retry (a retry of a task the worker never recorded travels as
  a fresh `WorkSubmit` for attempt n+1, which the worker accepts over a
  `not_known` tombstone; rule 2 still applies to it);
- **NoHistory**: it has no record of that task but has cleared history
  for that requester, so it can't say. The requester leaves the task
  OutcomeUnknown and offers only deleting it.

Expired on the requester is final, and such a task isn't asked about
again. If a result for it ever arrives anyway, the worker's word wins: it
is journalled and the task shows the worker's state.

For NotKnown to be a true answer, the worker never forgets a task id on
its own. When it purges a finished task (45 days after its result was
delivered; a result not yet delivered keeps the whole record, outputs
and report, however long that takes) it keeps a **tombstone**: the row's
key, attempt and final state, with the body cleared (tens of bytes).
Tombstones survive revoking, forgetting and trusting the requester again,
so a device trusted again can't be told NotKnown about work done before.
They go only when the worker's person clears Workshop history for that
requester; the worker then remembers that it did (one `meta` entry per
requester) and answers NoHistory, never NotKnown, about anything from it
that it doesn't hold.

A worker that is revoked or forgotten on the requester's side leaves its
tasks OutcomeUnknown for good; the app says so ("Laptop isn't trusted
now; what happened to this task isn't known") and offers deleting the
record, never retrying it elsewhere by itself.

### Inputs kept for a retry

A retry is only offered when it can run:

1. The worker **keeps the verified input blobs** of every attempt under
   the task's own tag, not the delivery's, from `received` until **7 days
   after the attempt's result is delivered** (the retry window, the same
   as the outputs). The requester shows "retry possible until <date>".
2. A `WorkRetry` carries the input references (hash, size) again. The
   worker uses its kept blob when the hash matches (iroh-blobs verifies
   it); otherwise it fetches the blob from the requester, which offers
   it again if it still has the same bytes (the person's file, hashed
   again).
3. If neither has the input, the worker records attempt n+1 and ends it
   at once as **Failed (`InputUnavailable`)**, before approval, and
   queues that result: the retry is answered, never silently accepted
   and left to wait. The app says the inputs are no longer kept on
   either device and offers a new task with the files picked again.
4. Revoking the requester, or the person deleting the task on the
   worker, drops the tag and the blobs with it.

### Journal events

`received`, `declined`, `approved`, `inputs_ready`, `queued`,
`started{attempt}`, `progress{done,total}` (coalesced: at most one row per
10 s per task), `finished{outcome}`, `result_queued`, `result_delivered`,
`cancel_requested`, `cancelled`, `interrupted`, `expired`,
`retry{attempt}`, `inputs_released`, `purged` (leaving a tombstone). The
requester journals its own side: `submitted`, `delivered` (the outbox's
Done), `seen{state}` (what a status answer or the result said; an older
answer arriving late never moves a task back), `outcome_unknown`,
`not_known` (the worker's answer that lets it record Expired),
`cancel_requested`, `retry{attempt}`. A task that is stopped while running
ends with `finished{cancelled}`; `cancelled` alone is for one that never
started. Each event has a time and, where it applies,
who caused it. **No content:** no file names beyond what the task already
holds, no parameters' text, no prompts, no outputs.

## Delivery: the outbox carries tasks, a live link carries progress

Two kinds of traffic, deliberately separate:

**Durable items go through the one outbox** on `relay/device/1`, as new
`DeviceMsg` variants inside one `Work` envelope, as group items already
do. They are retried, ordered per device, survive restarts, and are
deduplicated by the receiver:

| Item | From | Carries |
|---|---|---|
| `WorkSubmit` | requester | the task (no bytes); its inputs are offered as blobs, like `Files`, held by a named tag until the delivery ends, which is after the worker has fetched and verified them (journal step 1) |
| `WorkCancel` | requester | `task_id`, `attempt` |
| `WorkRetry` | requester | `task_id`, the next attempt, the input references (hash, size) again; its inputs are offered as blobs under the delivery's tag, as for `WorkSubmit`, when the requester still has them |
| `WorkResult` | worker | `task_id`, `attempt`, final state, outputs as artifact references (offered as blobs), the report |

The worker checks the work grant on each `WorkSubmit`, `WorkCancel` and
`WorkRetry` before it fetches a byte of their blobs, and refuses with
`Refused { reason }`, which the outbox already turns into a final Failed
delivery with a cause. A `WorkResult` needs no grant the other way (the
phone offers no work): the requester accepts it only for a task in its
own record, from the worker that task was sent to, for the attempt it
asked for, and refuses anything else.

From the code: the outbox speaks only `relay/device/1` today
(`outbox.rs`, `device::send`), and groups already ride it as their own
items. Putting durable work items there reuses the queue exactly, at the
cost of N5's rule 5 ("refused before a byte is read") for these items:
they are refused before any blob is fetched, which is what matters for
inputs. A second effect: items to one device go in order, so a large
input delays messages to that device behind it, as a large file does
today.

**Live traffic goes on its own protocol, `forge-relay/work/1`** (N5 rule
5): asked only by a device with a work grant, refused with 403 before
anything is read otherwise:

| Ask | Answer |
|---|---|
| `Hello` | as on `relay/device/1` |
| `CatalogAsk` | `Catalog { capabilities, resources, load, fresh_for_s }`, filtered to what the asker may use |
| `TaskStatusAsk { tasks }` | each task (`task_id`, attempt, and whether it is a reconciliation): its state, attempt and last progress, `NotKnown` for a task it never recorded (fenced with a tombstone only for a reconciliation), or `NoHistory` (only the asker's own tasks; see Reconciling) |
| `Watch { task_id }` | a stream of `Progress { done, total, note }` until a final state or the asker hangs up |
| `Approve` / `Decline` | **not** here: approval is only ever the worker's own person, locally |

Monitoring is best-effort: if the live link drops, nothing is lost,
because the result always comes back through the outbox. When the two
devices meet again, the requester asks `TaskStatusAsk` for its open and
OutcomeUnknown tasks to reconcile what it shows.

Messages on both are CBOR, pinned by golden fixtures as `relay/device/1`
is, so two builds keep understanding each other. Unknown variants are
refused, never guessed at.

## Availability (W1)

`Catalog` separates the worker's **hardware** (CPU architecture and
cores, memory, GPU name and memory, free storage) from what it is
**willing to offer now** (`Ready`, `Busy { queued }`, `Paused`, on
battery). Both are its own claims and shown as such.

An advertisement is a **lease**: `fresh_for_s` (60 s by default). The
requester shows a capability as available only while the lease holds;
after it, the device shows "last seen N minutes ago" and the requester
asks again before submitting. A cached catalog is never a reason to
believe a device can run something. In W1 the catalog is held in memory
only; no `work_resource_snapshots` table until scheduling (W7) needs
history.

## Execution and isolation

```rust
trait Worker: Send + Sync {
    fn descriptor(&self) -> Descriptor;
    /// Checks params and inputs against the descriptor; no side effects.
    fn validate(&self, task: &TaskSpec) -> Result<(), Refusal>;
    /// Runs one attempt in `room`. Returns when done, failed or stopped.
    fn run(&self, task: &TaskSpec, room: &WorkRoom, stop: &StopFlag) -> Outcome;
}
```

Blocking, on a blocking thread, as `LanguageModel::generate` already is
for asks; cancellation is the `stop` flag, which Relay also sets at the
deadline. No async trait and no `cancel` method: the flag is how Relay's
asks already stop. That only works if the worker looks at it, so the
contract is: **a built-in worker does its work in bounded steps** (for
`file.inspect`, reads of at most 1 MB) and checks the flag between them,
so it stops within a second; a tool worker's child process is killed
instead. A task is recorded Cancelled or `TimedOut` only once `run` has
returned or the process is gone, never while it may still be running.

**The work room.** Each attempt gets a fresh directory under Relay's data
directory, `work/<origin>/<task>/<attempt>/` (the requester's endpoint id first, so two requesters' tasks never share a room), with `in/` (the verified inputs,
copied from the blob store and made read-only) and `out/`. A worker reads
only `in/` and writes only `out/`; Relay collects `out/` as the outputs,
within the output limit, and removes the room when the result has been
delivered (or after 30 days).

**What W3 actually isolates, honestly:** `file.inspect` is built-in Rust
code running in the Relay process. Its boundary is the code itself: it
opens the files in `in/` and writes one report. That is tested (it can't
be given another path), but it is not a sandbox, and it shares the
process that holds the device key. That is acceptable for bounded,
reviewed, built-in code, and for nothing else.

**Workers that run a tool (W5 onward)** run it as a child process, never
through a shell, with:

- a fixed argument list built by the worker from validated params (a
  preset name, never a command line from the requester);
- the work room as its working directory, and its paths only;
- a cleared environment (only `PATH` and `LANG`), so no inherited
  credentials, tokens or `RELAY_AI_KEY`;
- time, memory and file-size limits (`setrlimit` on Linux), and its own
  process group, killed whole on cancel, revoke or timeout;
- no access to Relay's data directory or key file. A working directory
  and an empty environment don't restrict file access, so a tool runs
  only under a real boundary: a dedicated unprivileged user that can't
  read Relay's data directory, or bubblewrap (no network, only the room
  mounted). **With neither in force, a tool worker isn't offered**, and
  `relay work capabilities` says why. There is no weaker fallback.

Network access for a tool is off where the backend can enforce it, and
`ai.inference`'s only network use is the loopback model server it was
configured with. Each boundary claimed gets a test that tries to cross it.

## Failures

One closed list for every capability, so the app can explain each one:

| Failure | Meaning |
|---|---|
| `NotAllowed` | No grant, a person's device, or trust gone |
| `UnsupportedVersion` | The worker doesn't run that contract version |
| `InvalidRequest` | Params or inputs don't match the descriptor |
| `InputUnavailable` | An input couldn't be fetched or failed verification |
| `TooLarge` | An input or the outputs went over a limit |
| `TimedOut` | Ran past its time limit |
| `WorkerFailed { detail }` | The worker or tool failed; `detail` is a short, content-free reason |
| `WorkerUnavailable` | The capability was turned off, or its tool is missing |

Declined, Cancelled, Expired and Interrupted are states, not failures.

## Revocation

Taking away a `work:` grant, or revoking or forgetting the device:

- refuses new submissions, retries and live asks from it at once;
- cancels its tasks that are waiting (AwaitingApproval, Queued) and stops
  its running task within a second (the 250 ms check), recorded as
  Cancelled with the cause;
- stops serving its input blobs (the delivery's tag goes) and stops
  fetching from it;
- ends its receipts (tasks still `receiving`) as Cancelled (revoked),
  stops fetching their inputs, and queues their results, which the outbox
  then ends as "no longer trusted" if the device was revoked;
- keeps the task records and tombstones, so the person can see what
  happened, and a device trusted again can't be told NotKnown about
  earlier work;
- isn't undone by trusting the device again (grants start empty).

A result already delivered can't be recalled, and the app doesn't suggest
otherwise. A result not yet delivered to a device that is now revoked
ends with the delivery (the outbox's "no longer trusted").

## Storage

One schema step appended to `store.rs`'s `MIGRATIONS` in W2, only for
what W2 and W3 use. Both sides use the same tables, with a `role`.

```sql
CREATE TABLE work_tasks (
    origin TEXT NOT NULL,       -- requester endpoint id
    id TEXT NOT NULL,           -- task_id, hex
    role TEXT NOT NULL,         -- 'requester' or 'worker'
    peer TEXT NOT NULL,         -- the other device
    capability TEXT NOT NULL,
    version INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    state TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    changed_ms INTEGER NOT NULL,
    body TEXT NOT NULL,         -- the task's JSON: inputs, params, limits, deadline, outputs, report
    PRIMARY KEY (origin, id)
);
CREATE INDEX work_tasks_by_state ON work_tasks (role, state, changed_ms);
CREATE TABLE work_events (
    origin TEXT NOT NULL,
    id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    event TEXT NOT NULL,        -- the event's JSON, no content
    PRIMARY KEY (origin, id, seq)
);
```

Not created until needed: `work_capabilities` (what this device offers is
configuration, one `meta` row, until W5 needs per-resource settings),
`work_artifacts` (references live in the task body; bytes are blobs held
by tags), `work_approvals` (an event), `work_attempts` (events carry the
attempt), `work_resource_snapshots` (W7).

**Retention:** a worker keeps a finished attempt's outputs, and its
verified inputs (for a retry), until the result is delivered, then 7 days;
its record, report and events until the result is delivered, then 45
days, then `purged`, leaving a tombstone (key, attempt, final state) until
its person clears Workshop history for that requester, so it can still
answer `NotKnown` truthfully (see Reconciling). A requester keeps its tasks until the person deletes
them; deleting removes the record, events and stored outputs.

## Interfaces

### Linux CLI

```
relay work capabilities                     # what this device offers, and why not if not (tool missing, off)
relay work enable|disable <capability>       # offer it or stop
relay work capabilities <device>            # W1: what <device> offers me now
relay mine <device> on|off                   # W1: mark a trusted device as one of yours
relay grant <device> work:<capability> on|off|auto
relay work submit <device> <capability> <file>… [--param k=v]… [--wait]
relay work list                             # both roles: waiting for me, running, ready to review
relay work status <task>
relay work approve|decline <task>            # on the worker
relay work cancel <task>
relay work retry <task>
relay work collect <task> [--to DIR]         # save outputs
relay listen                                # also runs work, as it answers asks today
```

Work runs only while `relay listen` runs, as asks do now.

### iPhone (controller)

No new tab. On a device's screen, a **Workshop** section lists what that
device offers this phone (from its catalog). The phone offers nothing,
so it has no work grant switches yet. A **Work** list
(in Devices) shows tasks this phone sent: state, progress, and Ready to
review with Save and Share. Submitting: pick a file (the existing file
picker), pick a capability on a device, review what will be sent and
what it may use, Submit. FFI: `work_catalog(endpoint)`,
`submit_task(endpoint, capability, files, params)`, `work_tasks()`,
`cancel_task`, `retry_task`, `save_outputs`. Sending a file, asking for
work on a file, and sharing ongoing access stay three different actions
with three different words in the app.

The Swift for this comes in W3 and goes into the one combined Device Lab
build through the merge thread; the phone check needs that build.

## Ideas borrowed, not platforms imported

| From | Taken | Not taken |
|---|---|---|
| KDE Connect | Each device exchanges what it can do at connection time, and each plugin is switched on per paired device: our catalog and per-device `work:` grants | Its own pairing, transport and plugin system |
| Syncthing | The device id is the key; nothing is shared until each side names it; offline is normal and catches up later; the introducer (already in My Devices) | Its folder-sync model |
| Mesh LLM | Routing an AI request to the peer that has the model loaded, over iroh, with no central coordinator: the W4 catalog says which models are loaded and warm | Pooling one model across machines (distributed GPU memory is a non-goal) |
| BEAM / OTP | A supervisor that notices a worker died and decides by policy, never by accident; "let it crash" into a known state; links, so cancelling propagates: our Interrupted state and explicit retry, and W6's parent cancelling its children | A runtime or a process model |
| Kubernetes, Nomad, Ray, Celery | Nothing for now: each brings its own identity, network, queue and scheduler, which is exactly the second source of truth the architecture forbids |

## Threat model (own devices, W1 to W3)

| Threat | Answer |
|---|---|
| A device that isn't trusted, or is revoked, submits work | Refused at connection (403), as today |
| A trusted device without the grant | Refused per item; the capability isn't in its catalog |
| A person's device (W8 is later) | Refused: `work:` grants can't be given to it |
| A trusted device that isn't the person's (trusted from a code, never marked) | Refused: a grant needs the person's explicit mark, checked in Rust |
| A lost acknowledgement makes the requester think a task expired, and it is retried while the first attempt runs | The requester records OutcomeUnknown, never Expired, without the worker's answer; no retry until the worker says the attempt is final or NotKnown |
| A requester tries to read worker files through params | `file.inspect` has no path params; inputs come only as blobs it sent. Tests try `../`, absolute paths and symlinks in names |
| A malicious input (a crafted file) | `file.inspect` reads with bounded parsers and size limits; tools run in a child process with limits (W5) |
| A dropped connection makes a task run twice | The journal: known (origin, id) never starts again; Interrupted is never re-run by itself |
| A spoofed origin | The origin is the authenticated endpoint of the connection, never a field the requester writes |
| A result from a device that wasn't asked | The requester accepts a `WorkResult` only for its own task, from the worker it sent it to |
| Resource exhaustion on the worker | One task at a time; time, input and output limits; approval by default |
| Content in logs | Counts and states only (AGENTS.md rule 5); the journal holds no content |
| Credentials leaking to a tool | Cleared environment, no key path, dedicated user where set up (W5) |

## The roadmap

Small PRs; each says what is implemented, what is only documented, and
what is unverified.

| Stage | Work | Exit |
|---|---|---|
| **W0** | This specification | Contracts and security boundaries agreed |
| **W1** | Capability descriptor, local registry, `work:` grants, `forge-relay/work/1` catalog, leases, CLI | Two Linux nodes: one offers, the other sees it only with the grant; grant off or revoked stops it at once; a stale lease shows as stale. No execution |
| **W2** | Task schema and journal, the outbox items, approval, one-at-a-time queue, status and watch, cancel, retry (with inputs kept for the retry window), startup reconciliation, OutcomeUnknown and `TaskStatusAsk` reconciliation | Tasks survive restarts; a disconnected requester gets the state later; a requester that can't tell never retries; duplicates never create or run a task twice; cancelled and failed are told apart; an offline worker loses no accepted work. Uses a test-only worker |
| **W3** | The work room, `file.inspect`, outputs back through the outbox, iPhone controller | The first acceptance scenario below passes on Linux, then the iPhone submits to the laptop and saves the report |
| W4 | `ai.inference` from `relay serve-ai`: model identity, context and time limits, durable result without a live stream (streaming as an extra) | A disconnected requester collects an AI result later; model and device recorded; refusal, timeout and failure visible |
| W5 | `media.transcode`, `document.process`, `build.execute`, `storage.read/write` (folders as resources), the child-process backend | Each enabled on its own; scopes explicit; limits enforced; no capability reaches another's resources |
| W6 | Multi-device jobs: a parent task with independent children, bounded parallelism, partial results, child retry, aggregation | Uses several own devices; failed children retry alone; completed children aren't repeated |
| W7 | Recommending a device: eligibility, preferences, simple scoring that explains itself | Unsuitable devices excluded; estimates shown as estimates; manual choice stays |
| W8 | Evaluation: trusted people's devices, then whether any wider network makes sense | A written decision, built only if own-device use shows demand |

A centrally governed, opt-in compute pool (an authority, voluntary
capacity donations and contribution accounting) extends this roadmap
after W3 without changing W1 to W3: see [Workshop W0.5](relay-workshop-pool.md),
stages P1 to P5. For an administered network it takes the place of W8.

### PRs for W1 to W3

| PR | Scope |
|---|---|
| 1 | W0, this document |
| 2 | W1: descriptor, local registry, `work:` grant names, the `mine` mark, CLI for this device |
| 3 | W1: `forge-relay/work/1` catalog, grant filtering, leases, `relay work capabilities <device>` |
| 4 | W2: schema step, task record and journal, state machine (pure, unit-tested) |
| 5 | W2: the outbox items, approval, status and watch |
| 6 | W2: cancel, retry and its kept inputs, startup reconciliation, OutcomeUnknown and tombstones, revocation |
| 7 | W3: the work room and `file.inspect` |
| 8 | W3: outputs back, the end-to-end test, the iPhone controller (Swift) |

## First acceptance scenario (end of W3)

Two of the person's Linux devices, one bounded task, one returned result.
Each step is an automated test over localhost first, then a run between
the laptop and a second Linux machine.

1. Pair and trust the two devices as today.
2. Run `relay listen` on the worker with `file.inspect` enabled.
3. `relay mine <requester> on`, then `relay grant <requester>
   work:file.inspect on`, on the worker (the grant is refused before the
   mark).
4. The requester sees `file.inspect` in `relay work capabilities worker`;
   without the grant it sees nothing.
5. Submit a file for inspection.
6. Approve it on the worker; it runs.
7. Disconnect the requester while it runs (a test worker that waits).
8. Let it finish.
9. Reconnect: the result arrives through the outbox.
10. The requester verifies the report and the output hashes and stores it.
11. Submit the same `task_id` again: the worker answers with the
    existing result, and its journal shows one `started`.
12. Kill the worker mid-run and restart it: the task is Interrupted,
    shown on both sides, and not run again until retried.
13. Turn the grant off: new submissions are refused, and a running task
    is cancelled with the cause.
14. Lose the acknowledgement (a test that drops the worker's Done and
    then ends the delivery): the requester shows OutcomeUnknown and offers
    no retry; reconciling shows the worker's real state.
15. Retry a failed task after its inputs were released on the worker and
    deleted on the requester: attempt 2 ends Failed (`InputUnavailable`)
    at once, and nothing waits.

Then on the phone (needs the combined Device Lab build with W3's Swift,
and the laptop running `relay listen`): the iPhone submits a photo to the
laptop for `file.inspect`, the phone is locked during the run, and the
report appears when Relay is opened again. That proves the controller
role over a real route; it doesn't prove background delivery, which
Relay doesn't do.

## What W0 leaves open

- Where approval happens when the worker is a headless machine and the
  person is on the phone. W2 uses the worker's CLI; a "forward this
  approval to my phone" step is a natural W2 follow-up if the CLI proves
  awkward, but it would let one device approve work on another, so it
  needs its own decision.
- When Workshop stops being experimental: after W3's scenario and some
  real use, Reuben decides whether N8 adopts it.
