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

**First milestone (Reuben, 2026-11-29 16:12):** before the rest of
P2 to P5, one computer donates 5% of its CPU to another for one task:
[relay-workshop-first-milestone.md](relay-workshop-first-milestone.md),
which orders the next PRs.

P1 to P4 are proved **between the owner's own devices first**, as W1
to W3 are: the laptop is the authority and a donor, the phone requests.
Invited contributors come only at P5, and **P5 starts only once P1 to P4
have passed their acceptance tests** (below), by the owner's decision,
not because the earlier PRs merged. That keeps W8's spirit: evaluate
before expanding.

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
issued_at
policy_version    the version in force when signed
signature
```

A membership has **no expiry of its own**: a member is active only
while it holds at least one unexpired grant, so membership is kept alive
by renewing grants and there is one expiry system, not two that could
disagree. Suspending or revoking a member is a policy change (below).

**Grant** (what a member may request or donate)

```
grant_id          16 random bytes
network_id
subject_device_id
capability        a Workshop capability name, e.g. file.inspect
scope             request | donate, and its limits (largest input,
                  longest run, workload class; for donate, the resource
                  types it may offer)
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
it is signed by the pinned key; it names this device or the asker; a
grant hasn't expired; its `policy_version` is not older than the newest
policy this device has seen revoke that subject; and the subject isn't
revoked in that policy. Anything else is refused, and the refusal says
which check failed.

**Clock rollback.** Expiry is only as good as the device's clock. Each
device keeps the latest time it has trusted (the newest of its own
clock readings saved at each check, and the `issued_at` of every signed
record it has accepted), in `relay.db`. If its clock reads earlier than
that, it doesn't trust the clock: every check that depends on time fails
closed (grants are treated as expired, nothing new is accepted) until
the clock is past the saved time again. An expired grant never becomes
valid again because a clock moved backwards.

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
authority introduces members to each other as **pool contacts**, and a
pool contact is reachable for Workshop only, as a group contact is for
group items only. It stops being reachable when the authority revokes
it, when its last grant expires, or when this device leaves the network.

The restriction is a **protocol-level allowlist, deny by default**,
enforced where each item is read on `relay/device/1` and
`forge-relay/work/1` (the same place a group contact's `GROUP_ONLY`
rights are enforced today), never only in the app:

| Relay capability | Pool contact |
|---|---|
| Workshop task submission, cancel, retry | Allowed |
| Workshop results | Allowed |
| Catalog and task status on `forge-relay/work/1` | Allowed |
| Task-scoped input artifacts | Allowed: only the blobs a task in flight names, fetched for that task, never saved to the received folder |
| Ordinary messages and notes | Denied |
| General file sharing | Denied |
| Device discovery and the device list | Denied |
| Asks (AI) and sites | Denied |
| Group membership and group items | Denied |
| Anything this build doesn't list | Denied |

P1 has a test for every denied row: the item is refused before anything
it carries is read.

**The two relationships stay independent.** If a pool contact's device
is also a trusted Relay device of this one (the same person, known
both ways), each relationship keeps only its own rights: being a pool
contact adds nothing to the Relay trust, and being trusted adds nothing
to the pool. A local `work:` grant and a pool grant are checked
separately, and a task names which one it runs under.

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
| approval | Each task. Automatic approval is not offered for pool tasks through P5 (below) |
| expires_at | When the person must renew it |
| status | Active, Paused, Withdrawn, Expired |

An offer needs network authorisation too: the donor must hold an
unexpired **donate** grant for the capability, resource types and
workload class it offers. A signed offer alone authorises nothing; the
authority won't register it, and other members won't send to it,
without that grant.

The donor tells the authority **what it offers**, signed with its own
device key, so the authority can match and account. The authority can't
change an offer, extend it or make it bigger: an offer the donor didn't
sign doesn't exist.

The donor's controls, always within reach and never behind the
authority:

- **Pause**: no new tasks. Tasks already accepted carry on.
- **Withdraw**, with one of two choices the person makes there and then:
  - **Stop now**: no new tasks, waiting tasks Cancelled (worker), and the
    running task stopped at once (Cancelled (worker)).
  - **Finish current task**: no new tasks, waiting tasks Cancelled
    (worker), and the running task allowed to finish normally; the offer
    becomes Withdrawn when it has.
- **Stop this task**: always cancels that one running task, now.

Whichever is chosen is journalled on each task it touches
(`cancelled{cause: worker}` or `finished{cancelled}` with a note of the
withdrawal and the choice), so the record says why.

### Its life

| Step | What happens |
|---|---|
| Offer | The donor's person turns donations on and sets the limits |
| Register | The donor sends its signed offer to the authority, which records it |
| Allocate | The requester picks a donor (manual first); the allocation is checked against network policy and the offer |
| Authorise | The donor checks its own **donate** grant, the requester's **request** grant, the workload class, the task's limits against what's left of the offer, its availability window, and its person's approval |
| Execute | The built-in worker runs under the offer's limits, and the donor measures what it uses |
| Account | The donor records the result and an execution receipt; the requester acknowledges the result |
| Withdraw | At any time, by the donor's person, with the cancellation rules of W0 |

A paused or withdrawn donor gets no new work: the authority stops
matching it, and the donor refuses a submission even if one arrives.
Pausing never touches a task already accepted. Withdrawing with **Stop
now** ends the running task Cancelled (worker) through
`finished{cancelled}`; with **Finish current task** it ends however it
ends. Either way its result is queued, and nothing is retried by itself. A donor that just
disappears is the W2 case it already handles: its running task is
Interrupted at its next start, and the requester sees OutcomeUnknown
until they meet again.

### Local enforcement

The donor enforces its offer itself; the authority only describes it.

| Area | First implementation |
|---|---|
| Execution | Built-in workers only |
| CPU | Thread count passed to the worker; a CPU quota through a cgroup where the platform allows (Linux, a user systemd scope), and said plainly where it doesn't |
| Memory | A hard limit through the same cgroup (`memory.max`), the preferred way. Where no cgroup is available, the fallback is `RLIMIT_AS` on a child process, which caps **virtual address space**, not physical memory: it is weaker (it can refuse a task that would fit, and doesn't count shared memory), and the app and receipt say which was used. A task over its limit ends Failed (`TooLarge`) |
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

### Execution receipts: reported, acknowledged, validated

When a task ends, the donor signs an **execution receipt** with its
device key: the task and attempt, the outcome, start and finish times,
the measured usage and how it was measured, the worker and its version,
the grant it ran under. The receipt travels with the result.

When the result arrives, the requester signs a short
**acknowledgement** of that receipt (it has the result, and the outcome
matches what the receipt says).

Three states, never mixed:

| State | Meaning | Built |
|---|---|---|
| **Reported** | The donor signed the execution receipt: it claims it did the work and measured this much | P3 |
| **Acknowledged** | The requester also signed: it received the result and agrees it matches the receipt | P3 |
| **Validated** | The work passed an independent correctness check | Later |

Acknowledged is **agreement about the receipt, not proof that the
computation was right**: a faulty worker can return a wrong result that
the requester acknowledges without being able to tell. Validation comes
later and differs by workload: deterministic jobs (`file.inspect`) can
be re-run or checked against known answers; AI inference has no simple
check and is never called validated by default. Reports count a
contribution as acknowledged only with both signatures, as reported
with the donor's alone, and not at all with neither. The authority
records all of them but can't raise a contribution's state on its own
word, and a worker's self-reported success is never enough. Any future
reputation is built on validated work, not acknowledged work.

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
- recent activity: workload class, duration, outcome, and whether it
  is reported, acknowledged or validated.

Never task content: no file names beyond what the task already showed
for approval, no inputs, no outputs. The authority's view is the same
shape across members.

## Eligibility

A task may go to a donor only when all hold:

- the donor is an admitted member, not revoked, holding an unexpired
  **donate** grant for the capability, resources and workload class;
- the donor has an active offer, inside its availability window;
- the requester holds an unexpired **request** grant for the capability;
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
seen by the donor, and says so on both sides:

- **Requester**, before sending: "The donor's device and its operator
  can see this task's inputs and results. Don't send confidential
  material."
- **Donor**, on the approval screen of every incoming pool task: the
  privacy profile (Standard), the requester (a pool member's display
  name), the workload class, the resources asked for, and "Task content
  is visible to you".

Encrypted transport doesn't make computing confidential, and nothing
says it does.

In Workshop's privacy tiers (a core principle, Reuben 2026-11-29; C0,
`relay-confidential-compute.md` in PR #508), P1 to P5 build **Tier 0**
(local only: the person's own devices) and **Tier 1** (standard
donation: the donor can inspect the task). Work the donor must not see
needs **Tier 2** (an attested confidential environment) or **Tier 3**
(cryptographic computation, research), which C0 specifies and C1 to C3
build separately. Until then a task asking for Tier 2 or 3 is refused,
never run at Tier 1 (no silent downgrade), and the requester sets the
tier, never the donor. Nothing in P1 to P5 depends on C0.

## Acceptance tests before any outside contributor

| Test | Expected |
|---|---|
| A device that isn't a member submits work | Refused before any input is fetched |
| A member has a grant but the donor has no offer | No allocation; the submission is refused |
| The donor pauses | No new allocations; the running task carries on |
| The donor withdraws with Stop now during a run | The running task ends Cancelled (worker); waiting tasks Cancelled; never retried by itself |
| The donor withdraws with Finish current task | No new or waiting tasks run; the running task completes normally; then the offer is Withdrawn |
| A donor without a donate grant offers capacity | The offer isn't registered, and submissions to it are refused |
| A pool contact sends a message, a file, an ask, a device-list ask, a site request or a group item | Each refused at the protocol before anything it carries is read |
| A pool contact is also a trusted device | Neither relationship gains rights from the other |
| The device's clock is moved back past a grant's expiry | The grant stays expired; time-dependent checks fail closed |
| The authority revokes a member | New work from it refused once the policy arrives, and at the latest when its grant expires |
| The requester disconnects | The donor keeps the task's state; the result waits in the outbox |
| The donor crashes | The task is Interrupted at its next start, never rerun |
| A duplicate task arrives | No second run, no second allocation, no second accounting event |
| A task asks for more than the offer allows | Refused on arrival; a running task over its memory limit is stopped |
| A task fails halfway | The measured use and the failure are recorded; nothing counts as delivered |
| The authority goes offline | Existing grants work until they expire; local limits still hold; no new grants |
| An execution receipt or acknowledgement is missing | The contribution isn't reported as acknowledged |

## Decisions locked for the first implementation

| Decision | Choice |
|---|---|
| Authority | One, centrally administered by the network owner |
| Network | Private, invitation only |
| Donations | Voluntary, no credits |
| Who | The owner's own devices first, then invited contributors (P5) |
| Approval | Each task. No automatic approval for pool tasks through P5 |
| Scheduling | Manual device choice |
| Execution | Built-in workers only |
| Accounting | Measured use; reported and acknowledged receipts (validated later) |
| Authority key | Made on the laptop, encrypted offline backup, documented recovery; loss of both = a new network |
| Joining | A one-time, expiring word-code invitation bound to the joining device's public key |
| Grant lifetime | 7 days, renewed while the member stays admitted |
| GPU | One whole device per task |
| Withdrawal | The donor can stop new work at any time: Stop now or Finish current task |
| Anonymity | Not a goal for the first test |

## The authority key

- The Ed25519 key is generated on the laptop (the authority device), and
  its secret key is kept in a file readable only by the user Relay runs
  as (mode 0600), outside the Relay data that is backed up or synced.
- An **encrypted offline backup** is made when the network is created,
  with a passphrase the owner keeps, and the owner keeps the backup off
  the laptop (a USB key, printed). Restoring from it is an explicit
  procedure documented in P1, never automatic.
- The secret key is never put in ordinary Relay backups, never sent to
  a member, never synced.
- Losing both the key and its backup is losing that network's identity:
  the owner creates a new network and members join again. No other
  recovery is invented. Key rotation is a later specification, and
  "a new key is a new network" is a **known limitation of this
  experiment**, not the permanent recovery model (Reuben's review,
  2026-12-05).
- **Rollback can't undo a revocation.** Each policy the authority signs
  is also kept, signed, beside the key (`<network>.policy`, 0600, written
  whole and renamed into place), outside Relay's data folder, and it only
  moves forward. Putting back an older copy of Relay's database, or
  restoring an older backup, takes that newest policy again when Relay
  opens and before any authority change, so a revoked or suspended
  member stays so and nothing is signed for it from the older state. A
  damaged kept policy fails closed. Losing both the database and that
  folder falls back to the backup alone. (Built on #514.)

## Joining

A word code is the invitation, never the member's identity, and grants
nothing by itself:

1. The authority creates a **one-time invitation**: a word code, as
   pairing has today, that expires after a short time (15 minutes to
   start).
2. The joining device uses its own existing Relay key pair (its iroh
   endpoint key); nothing new is generated for it, and nothing secret
   leaves it.
3. During enrolment the invitation is **bound to that device's public
   key**: the authority signs a membership for exactly that endpoint id.
4. The invitation is then used up: a second use, or a use after it
   expires, is refused.
5. Grants come separately, from the authority, as policy allows. The
   code itself grants no compute.

## What W0.5 leaves open

- **Whether a donor sees who asked.** The first test shows the
  requester's display name to the donor's person for approval; a
  pseudonymous mode is a later stage.
- **Automatic approval for narrow workload classes**, after P5, once
  real use and security testing justify it. It's off until then.
- **Validation** of results, workload by workload, before any
  reputation is built on the ledger.
