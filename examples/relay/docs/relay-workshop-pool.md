# Relay Workshop W0.5: an authority and voluntary compute donations

Status: specification, 2026-11-29. Proposed; nothing here is built.
Reuben's decision of 2026-11-29 (15:27) is the basis. It extends the
[Workshop W0 specification](relay-workshop.md) and the W2 task record
and journal; it doesn't replace either, and it changes none of W1 to W3.

## The decision

The first wider model is a **centrally governed, opt-in compute pool**.
Contributors voluntarily lend spare capacity to approved workloads. They
keep ownership and control of their devices. One **authority** controls
who is admitted, what they may request, job policy and accounting. It
gets **no remote access** to anyone's machine.

A donation is of **capacity**, not of hardware or ownership. A
contributor can pause or withdraw at any time, and the system copes with
that without losing task integrity.

One rule is non-negotiable:

> The authority decides who may request work. The contributor's device
> always has the final say over what it actually runs.

## What stays as it is

The pool is built from Workshop, not beside it:

- **Tasks.** `work_tasks` and `work_events` stay the one source of truth
  for a task's life: receipts, the state machine, OutcomeUnknown,
  tombstones, explicit retries, Interrupted never rerun. Pool records
  point at a task (origin, `task_id`, attempt); they never keep a second
  copy of its state.
- **Delivery.** Tasks and results travel through the one outbox on
  `relay/device/1`; the live catalog and status go on
  `forge-relay/work/1`. No second outbox, transport or identity.
- **Workers.** Only built-in workers (`file.inspect` first). No remote
  shell, scripts or uploaded executables.
- **Approval.** Each task is approved on the worker by default.
- **Scheduling.** The person picks the device. No automatic scheduler
  until a later stage.

## The roadmap, with the pool added

The W0 milestones keep their order. The pool comes after W3 proves a
task end to end, and absorbs W8 ("trusted people's devices") for the
case of an administered network.

| Stage | Work | Exit |
|---|---|---|
| W1 to W3 | As in W0: discovery, the task lifecycle, `file.inspect` end to end | W0's first acceptance scenario passes |
| **W0.5** | This specification | The authority, donation and accounting contracts are agreed |
| **P1** | Authority identity, membership, signed grants, policy versions, revocation | An unauthorised device can't submit or run a pool task |
| **P2** | Donation offers: local limits, workload restrictions, pause, expiry, withdrawal, local enforcement | A donor offers and withdraws capacity without any change to Relay's device trust |
| **P3** | Allocations and accounting: reservations, measured use, execution receipts, reports | Every allocation reconciles against a task and a worker receipt |
| **P4** | The first donated worker: `file.inspect`, then a controlled `ai.inference` | One device donates and another uses it without going past the donor's consent |
| **P5** | The private invited network: a few invited contributors, admission and revocation, a basic operator view | A contributor who isn't the owner's own device takes part safely |
| Later | Automatic scheduling across contributors, broader workloads, pseudonymous participation | Each its own decision |

P1 to P4 are proved **between the owner's own devices first**, as W1
to W3 are: the laptop is the authority and a donor, the phone requests.
Invited contributors come only at P5.

## Two permissions, neither replacing the other

| | Who decides | What it says | Where it is checked |
|---|---|---|---|
| **Network permission** | The authority | This device is a member, and may request (or donate to) these capabilities | Every device, against the authority's signature and policy version |
| **Machine permission** | The donor's person, on the donor | This device offers this much capacity, for these workloads, until then | The donor, before a task is accepted and while it runs |

A pool task runs only when **both** hold, on top of everything W0
already checks (the capability is offered, the version, the params, the
inputs).

How this sits with today's rules:

- **Being trusted grants nothing.** As in N5 and W1, a trusted Relay
  device has no compute rights from trust alone. The authority's grant is
  a separate, signed record.
- **Own devices keep their path.** A local `work:` grant to a device
  marked `mine` (W1) still works without any authority: it is the
  owner's machine permission and network permission at once. Pool
  membership is a second path to the same checks, never a way around
  them.
- **Mine stays mine.** A pool member is never marked `mine`, and an
  authority grant never sets the mark.

## The authority

### What it can and can't do

| Responsibility | The authority can | The authority can't |
|---|---|---|
| Membership | Admit, suspend and revoke members | Re-enable a donor who withdrew locally |
| Permissions | Issue capability grants | Grant use of a resource nobody offered |
| Workloads | Approve workload classes and their limits | Run arbitrary commands on a contributor's machine |
| Scheduling | Match tasks to eligible donors (later; manual first) | Exceed a donor's local limits |
| Accounting | Record allocations and what was consumed | Claim unmeasured use was consumed |
| Audit | Read network-level records | Read private task content it doesn't need |

The first implementation has **one network owner** (Reuben). The data
model keeps the roles apart (`admin`, `requester`, `donor`) so more
administrators can come later without a new format; no multi-admin
governance is built.

### Identity

- The authority is a **key pair of its own** (Ed25519), separate from
  any device's iroh key. Its secret key stays on the authority device and
  never travels. Its public key is the **network id**.
- The authority runs on one of the owner's trusted devices (the laptop
  first). It is a role, not a cloud server: devices keep working with
  each other when it is offline.
- Each member **pins** the authority's public key when it joins, and
  accepts no other for that network. Changing the key is a new network
  (key rotation is left to a later stage and says so).
- The authority's records reach members over Relay itself: through the
  outbox as a new `Pool` item, the way groups carry their updates, from
  the authority device as one of the member's contacts (below).

### Records it signs

Every record is CBOR, signed by the authority's key over its exact
bytes, and pinned by golden fixtures, like Relay's other messages.

**Membership**

```
network_id        the authority's public key
member_id         the member device's endpoint id
display_name      for people; never used for a decision
roles             any of: requester, donor
issued_at, expires_at
policy_version    the version in force when signed
signature
```

**Grant** (what a member may request or donate)

```
grant_id          16 random bytes
network_id
subject_device_id
capability        a Workshop capability name, e.g. file.inspect
scope             request | donate, and its limits (largest input,
                  longest run, workload class)
issued_at, expires_at
policy_version
signature
```

**Policy** (the current version)

```
network_id
policy_version    goes up by one with every change
revoked           member ids revoked at or before this version
workload_classes  the classes the network approves, with their limits
issued_at
signature
```

### Verifying

A device accepts a membership or grant only when all of these hold:
it is signed by the pinned key; it names this device or the asker; it
hasn't expired; its `policy_version` is not older than the newest
policy this device has seen revoke that subject; and the subject isn't
revoked in that policy. Anything else is refused, and the refusal says
which check failed.

### Revocation and an offline authority

- Revoking a member raises `policy_version` and lists the member in the
  next policy. Members take the newest policy they hear about and refuse
  the revoked member's grants from then on. The authority sends the new
  policy to every member through the outbox at once.
- Grants are **short-lived** (7 days to start; the authority renews them
  while the member stays admitted). A member that never hears a
  revocation stops honouring the revoked grant when it expires: the
  window is bounded and stated in the app.
- With the authority offline, everything already granted keeps working
  until it expires, and every donor's local policy keeps being enforced.
  **No new grant** can be made. That is the intended trade-off: the
  pool degrades to "what was already allowed", never to "anything goes".

### How members reach each other

Relay connects only trusted devices. Asking every donor to trust every
requester by hand doesn't scale, and trusting a stranger fully would
give them far more than compute (messages, files, devices list).

So the pool reuses the **group contact** pattern from groups: the
authority introduces members to each other as **pool contacts**. A pool
contact is reachable for Workshop items only, as a group contact is for
group items only. It gets no messages, no files, no device list, no
asks, no sites. It stops being reachable when the authority revokes it,
when its membership expires, or when this device leaves the network.

## Donations

### The offer

A donation is a **resource offer**, made on the donor by its person,
and enforced there.

| Field | Meaning |
|---|---|
| `offer_id` | 16 random bytes |
| device | The donor's endpoint id |
| resources | CPU threads, RAM, GPU device(s), optionally scratch storage |
| maximum allocation | The most one task may use, and the most all tasks may use together |
| availability | When it accepts work: always, or daily windows in the donor's time zone |
| workloads | The workload classes it accepts (a subset of what the network approves) |
| approval | Each task (default) or automatic, per workload class |
| expires_at | When the person must renew it |
| status | Active, Paused, Withdrawn, Expired |

The donor tells the authority **what it offers**, signed with its own
device key, so the authority can match and account. The authority can't
change an offer, extend it or make it bigger: an offer the donor didn't
sign doesn't exist.

The donor's controls, always within reach and never behind the
authority:

- **Pause**: no new tasks. Tasks already accepted carry on.
- **Withdraw**: no new tasks, waiting tasks cancelled, and the person
  chooses whether the running task finishes or stops now.
- **Stop this task**: one running task, now.

### Its life

| Step | What happens |
|---|---|
| Offer | The donor's person turns donations on and sets the limits |
| Register | The donor sends its signed offer to the authority, which records it |
| Allocate | The requester picks a donor (manual first); the allocation is checked against network policy and the offer |
| Authorise | The donor checks the requester's grant, the workload class, the task's limits against what's left of the offer, its availability window, and approval |
| Execute | The built-in worker runs under the offer's limits, and the donor measures what it uses |
| Account | The donor records the result and an execution receipt; the requester acknowledges the result |
| Withdraw | At any time, by the donor's person, with the cancellation rules of W0 |

A paused or withdrawn donor gets no new work: the authority stops
matching it, and the donor refuses a submission even if one arrives.
Pausing never touches a task already accepted. Withdrawing during a run
ends that task **Cancelled (worker)** through `finished{cancelled}`, its
result is queued, and it is never retried by itself. A donor that just
disappears is the W2 case it already handles: its running task is
Interrupted at its next start, and the requester sees OutcomeUnknown
until they meet again.

### Local enforcement

The donor enforces its offer itself; the authority only describes it.

| Area | First implementation |
|---|---|
| Execution | Built-in workers only |
| CPU | Thread count passed to the worker; a CPU quota through a cgroup where the platform allows (Linux, a user systemd scope), and said plainly where it doesn't |
| Memory | A hard limit through the same cgroup, or `RLIMIT_AS` for a child process; a task over it ends Failed (`TooLarge`) |
| GPU | One whole device, chosen by the donor, exclusive for the task; no fractional sharing. The worker sees only that device |
| Files | Only the task's input artifacts, in its own scratch folder |
| Network | None for the worker by default |
| Environment | Cleared; no host secrets, no home folder |
| Privileges | None beyond the donor's own user; never administrator |
| Cancellation | Takes effect within a second (W0's 250 ms check) |
| Audit | Signed grant checked on arrival; signed execution receipt at the end |

A task that asks for more than the offer has left is refused on
arrival (Declined, `NotAllowed`), never queued in the hope that room
appears.

## Accounting

A **contribution ledger**, not a financial one: no credits, tokens,
prices or rewards until the measurements are trusted.

### Four measurements, never mixed

| Measurement | Meaning | Who says it |
|---|---|---|
| Offered | Capacity the donor made available, over time | The donor's signed offer |
| Reserved | Capacity allocated to one task | The allocation |
| Consumed | What was actually measured while it ran | The donor's execution receipt |
| Delivered | Work that completed and whose result the requester has | The requester's acknowledgement |

A donor that offers 10 GPU-hours, gets 2 hours of work allocated, and
runs a task that fails after 20 minutes has: 10 offered, 2 reserved, 20
minutes consumed, nothing delivered. It is never reported as 2 hours of
successful contribution.

### Records

These are logical records. P3 adds only the tables it uses, in one
schema step appended after W2's, and none of them copies a task's state.

| Record | Purpose |
|---|---|
| authority | The pinned network id and the newest policy seen |
| memberships | Who is admitted, suspended or revoked, as signed |
| pool_grants | What each member may request or donate, as signed |
| resource_offers | What each donor offers, as it signed it |
| work_allocations | Which offer's resources went to which task attempt |
| contribution_events | Append-only accounting events |

An allocation:

```
allocation_id
offer_id
task: origin, task_id, attempt      (points into work_tasks)
requester_id, worker_id
resource_type, reserved_amount
started_at, finished_at
measured_usage, measured_by         (see below)
outcome                             (the task's final state)
receipt_id
policy_version, grant_id
```

Contribution events are **append-only**: a correction is a new event
that names the one it corrects, never an edit.

### Execution receipts, and what "verified" means

When a task ends, the donor signs an **execution receipt** with its
device key: the task and attempt, the outcome, start and finish times,
the measured usage and how it was measured, the worker and its version,
the grant it ran under. The receipt travels with the result.

When the result arrives, the requester signs a short
**acknowledgement** of that receipt (it has the result, and the outcome
matches). A contribution is **verified** only with both signatures.
With the receipt alone it is "reported by the donor"; with neither it
is not counted. The authority records both, but can't make a
contribution verified on its own word, and a worker's self-reported
success is never enough.

### Measuring honestly

| Resource | Measured | How |
|---|---|---|
| Wall time | Yes | The journal's `started` and `finished` |
| CPU time | Yes, for a child process | `getrusage` of the child, or the cgroup's `cpu.stat` |
| Peak memory | Yes, for a child process | `getrusage` max RSS, or the cgroup's `memory.peak` |
| GPU | Device and duration only | The device assigned and the wall time. Utilisation and VRAM are **not measured** until a worker can read them reliably, and the report says "not measured", never a guess |

Each value carries `measured_by` (`journal`, `rusage`, `cgroup`,
`assigned`, `not_measured`), so a report can never pass an estimate off
as a measurement.

### What contributors see

A contribution report on the donor, built from its own ledger:

- capacity offered over the period;
- measured compute consumed;
- tasks accepted, completed, failed, cancelled;
- recent activity: workload class, duration, outcome, verified or not.

Never task content: no file names beyond what the task already showed
for approval, no inputs, no outputs. The authority's view is the same
shape across members.

## Eligibility

A task may go to a donor only when all hold:

- the donor is an admitted member, not revoked or expired;
- the donor has an active offer, inside its availability window;
- the requester holds an unexpired grant for the capability;
- the donor accepts the task's workload class;
- the task's requested resources fit within what the offer has left;
- the network's policy permits the requester and the workload;
- the donor's own policy accepts the task (and its person approves it,
  where each task is approved).

The person picks the donor for the first test, as W0 does. A simple
FIFO queue per donor (W2's one-at-a-time queue) is enough. A scheduler,
using availability, capability, load, temperature, estimates, windows,
priority and transfer cost, comes only after the manual flow works.

## Privacy

A donor runs a pool task as a Standard task (W0's `PrivacyProfile`):
its person and its operating system can see the task's inputs and
results. For the owner's own devices that is fine. For invited
contributors, P5 accepts only workload classes whose content may be
seen by the donor, and the app says so before a task is sent. Work that
the donor must not see waits for the confidential-compute track (C0, its own
specification in PR #508), which
this specification doesn't change.

## Acceptance tests before any outside contributor

| Test | Expected |
|---|---|
| A device that isn't a member submits work | Refused before any input is fetched |
| A member has a grant but the donor has no offer | No allocation; the submission is refused |
| The donor pauses | No new allocations; the running task carries on |
| The donor withdraws during a run | The task ends Cancelled (worker), never retried by itself |
| The authority revokes a member | New work from it refused once the policy arrives, and at the latest when its grant expires |
| The requester disconnects | The donor keeps the task's state; the result waits in the outbox |
| The donor crashes | The task is Interrupted at its next start, never rerun |
| A duplicate task arrives | No second run, no second allocation, no second accounting event |
| A task asks for more than the offer allows | Refused on arrival; a running task over its memory limit is stopped |
| A task fails halfway | The measured use and the failure are recorded; nothing counts as delivered |
| The authority goes offline | Existing grants work until they expire; local limits still hold; no new grants |
| An execution receipt or acknowledgement is missing | The contribution isn't reported as verified |

## Decisions locked for the first implementation

| Decision | Choice |
|---|---|
| Authority | One, centrally administered by the network owner |
| Network | Private, invitation only |
| Donations | Voluntary, no credits |
| Who | The owner's own devices first, then invited contributors (P5) |
| Approval | Each task, by default |
| Scheduling | Manual device choice |
| Execution | Built-in workers only |
| Accounting | Measured use and signed execution receipts |
| GPU | One whole device per task |
| Withdrawal | The donor can stop new work and revoke consent at any time |
| Anonymity | Not a goal for the first test |

## What W0.5 leaves open

- **Where the authority key lives** and how it's backed up. The laptop
  is headless; losing the key means a new network. A backup the owner
  keeps offline is the likely answer, decided at P1.
- **How a contributor joins.** A word code from the authority (as
  pairing works today) is the likely first step; an invite link later.
- **Grant lifetime.** 7 days is a starting value, to be tuned once
  revocation is tested.
- **Whether a donor sees who asked.** The first test shows the
  requester's display name to the donor's person for approval; a
  pseudonymous mode is a later stage.
- **Automatic approval for pool tasks.** Allowed per workload class in
  the offer, but whether P5 permits it at all is the owner's call when
  P5 starts.
