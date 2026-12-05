# Workshop's first milestone: two computers, one donated task

Status: implementation plan, documentation only. Reuben, 2026-11-29
16:12. It narrows what comes next to one working thing, built on the
Workshop specification ([relay-workshop.md](relay-workshop.md)), the
compute pool rules ([W0.5](relay-workshop-pool.md)) and P1 part 1 (PR
#514). It adds no new architecture.

It changes one thing about order: W0.5 put the pool after W3 (a task
between the person's own devices, granted with `work:` grants). The
first task now goes through the pool instead, so pool admission,
grants and the pool-contact boundary are proved with it. Both
computers are still Reuben's own, as W0.5 requires before P5. W1's
own-device grants stay as built, and the task items, journal and worker
are the same code either way.

> Two Relay installations, on two separate computers, with one donating
> 5% of its CPU to the other. The requester sends a small task, the
> contributor executes it, and the result comes back. Both people can
> see what's happening, and the contributor can stop at any time.

**Not in this milestone:** FHE, MPC, TEEs and confidential GPUs;
distributed or split model inference; automatic task approval; payments
or a marketplace; scheduling across several contributors; the
contributor app and its profiles ((`relay-contributing.md`, PR #508)
stays a later direction). The privacy-tier and contributor documents
are parked.

## The two computers

| | Requester | Contributor |
|---|---|---|
| Machine | Reuben's laptop (Ubuntu, `create`) | A second Linux computer (the GTX 1060 box, CPU only) |
| Pool role | The **authority**, and a member with a `request` grant | A member with a `donate` grant |
| Runs | `relay listen` | `relay listen`, with a donation offer |

The authority is on the requester here only because that is where the
key already is (P1 part 1). Nothing depends on it: the authority could
be either machine, or a third.

The two machines do **not** need to trust each other as Relay devices.
They meet as **pool contacts** (W0.5, How members reach each other):
reachable for Workshop items only, nothing else.

## What happens, step by step

1. On the laptop: `relay pool create`, then `relay pool backup FILE`
   (P1 part 1, done).
2. `relay pool invite Contributor donate` prints a one-time four-word
   code and the laptop's device id (15 minutes; `relay listen` keeps
   running on the laptop to answer).
3. On the contributor: `relay pool join <laptop-device-id> CODE [--to
   host:port]`. Its own Relay key is bound into a membership signed for
   exactly that device; the code is used up. (Built in PR 1.)
4. On the laptop: `relay pool admit <laptop-device-id> Laptop request`
   (the authority admits its own device as a member), then `relay pool
   grant contributor file.inspect donate` and `relay pool grant laptop
   file.inspect request`. Records reach members through the outbox
   (`relay pool sync` sends them again). Every member gets the whole
   roster (the policy, every membership and every grant): that is how
   the authority introduces members to each other, so the contributor
   can check the laptop's `request` grant from what it holds. (Built in
   PR 2.)
5. On the contributor: `relay pool donate --cpu 5% --memory 256MB`
   (the offer, signed by the contributor). It refuses if this computer
   can't enforce those limits (below).
6. On the laptop: `relay work capabilities contributor` shows
   `file.inspect`, offered at 5% CPU.
7. On the laptop: `relay work submit contributor file.inspect FILE`.
8. On the contributor: `relay work pending` lists it with the
   requester's member name, the workload class, the input size and
   "Task content is visible to you". `relay work approve TASK` (each
   task; no automatic approval), or `relay work decline TASK`. The
   requester can `relay work cancel TASK` until it runs. (Built in PR 2:
   the submission is checked against both grants before its input is
   fetched, its input arrives as a BLAKE3-verified blob held for the
   task, never saved to the received folder, and a repeated submission
   is answered from W2's record.)
9. It runs inside the 5% limit. Both sides see the state with `relay
   work status`: the requester sees Queued, Running, Done; the
   contributor also sees CPU time and memory used so far.
10. The result comes back through the outbox; the requester checks its
    hashes and saves the report.
11. Stopping, at any point on the contributor: `relay work stop TASK`
    (this task, now), `relay pool pause` (no new tasks), `relay pool
    withdraw --now | --finish` (W0.5's two choices). The requester sees
    Cancelled (worker) with the reason.

**Built in PR 4 (the worker), before PR 3, by Reuben's order of
2026-12-05 (correctness tests, then the worker, then enforced limits,
then the two-computer run):** steps 9 to 11 without the 5% limit and
without `pause` and `withdraw`, which come with the donation offer.

- While `relay listen` runs, approved tasks run one at a time, oldest
  first, each in a child process: `relay work-child ROOM`, started with
  a cleared environment, in a fresh work room (`<data>/work/rooms/<task>`)
  holding only the input, with nothing on stdin, stdout or stderr. The
  child never opens Relay's data or keys. The room is deleted afterwards
  and the input let go.
- `Started` is in the journal before the child starts. A task found
  Running when the runner starts (its process ended mid-run) becomes
  Interrupted, and nothing runs it again by itself.
- CPU time and the highest memory are read from `/proc/<pid>` about
  twice a second and saved with the task every second; `relay work
  status` on the contributor shows them while it runs and after. They
  are **measured, not enforced** yet: the cgroup scope below is the next
  PR, with the offer.
- A run ends Completed (the report, at most 64 KB, travels whole in the
  `WorkResult` item; the requester checks its BLAKE3 and size before
  saving it under `<data>/work/results/<task>/`, and makes the task
  Failed if the check fails), Failed (the child failed, left no report,
  or its report is over the limit: TooLarge), Failed TimedOut (past the
  task's `max_seconds`), or Cancelled: by the contributor (`relay work
  stop`, which kills the child at once), by the requester (`relay work
  cancel`, noticed within half a second), or because the grants went
  (checked again every 2 seconds while it runs: Cancelled, revoked).
- `relay work result TASK` on the requester prints the report.

## What makes 5% true

- **What 5% means:** 5% of the computer's **aggregate logical CPU
  capacity**, across all Workshop work together. On an 8-thread machine
  that is 0.4 of one thread.
- **How it is enforced:** the task runs in a **child process** (`relay`
  started again in a worker mode, given only its work room), placed in
  its own cgroup v2 scope through the user's systemd (`systemd-run
  --user --scope -p CPUQuota=… -p MemoryMax=… -p TasksMax=…`). The
  quota is per scope, so it is also the total for all Workshop work,
  since tasks run one at a time.
- **Where it can't be enforced** (no user systemd, no cgroup v2), the
  contributor's `relay pool donate` refuses and says why. There is no
  weaker fallback for a donation; percentages are never just displayed.
- **The wall-clock limit:** a task is stopped at the workload class's
  `max_seconds` (300 s for `files`) whatever its CPU use.
- **What is measured:** the scope's `cpu.stat` (`usage_usec`) and
  `memory.peak`, reported live to the contributor and in the result.
- The child gets a cleared environment and only its work room. It is
  still the contributor's own user, so it is **not** a sandbox against
  the built-in worker's own code (W0's honest limit); it does keep the
  task from using more than the offer.

## The task

`file.inspect`, the W0 built-in worker: it reads one file and returns a
report (size, type sniffed from its first bytes, SHA-256, line count for
text). It is deterministic, has no network and touches only its input.
For the milestone run the input is large (a 1 GB file of text), so a 5%
cap is visible: the same file inspected without a cap finishes many
times faster, and the measured CPU share stays at or below 5% plus the
measuring margin.

Text processing, embeddings, small classifiers and document indexing are
Reuben's stage 5, after this milestone.

## Privacy boundary, stated plainly

This is a **Tier 1, public** task in C0's terms: the contributor can see
the input and the result. Both screens say so (W0.5, Privacy). The
contributor never gets the requester's Relay identity key, messages,
files, devices list or anything else Relay holds: pool contacts reach
Workshop items only, enforced where items are read, deny by default,
with a test for every denied kind. No task content in logs.

## The PRs

Each is small, says what is built, documented and unverified, and keeps
`cargo test`, clippy and the app parity check green. All Rust and Linux
CLI; no Swift until the milestone has passed.

| PR | Scope | Builds on | Exit (automated, two Relay cores on one machine over localhost) |
|---|---|---|---|
| **1** (= P1 part 2) | Pool records delivered to members through the outbox (`Pool` item); `relay pool invite` / `join` (one-time, 15-minute code bound to the joining device's key); **pool contacts** with the deny-by-default allowlist | #514 | A device that isn't a member, or whose grant expired or was revoked, can't submit and is refused before anything is read; every denied kind has a test; an invitation works once |
| **2** (= W2 PR5, pool-aware) | `WorkSubmit`, `WorkCancel`, `WorkResult` outbox items; arrival checks the pool grant (request on the sender, donate here) before any input is fetched; approval and the pending list; `relay work submit | pending | approve | decline | status` | #510, PR 1 | A submitted task waits for approval, is declined or approved; duplicates create nothing twice (W2's journal) |
| **3** (= P2, the smallest part) | One donation offer per device: CPU share, memory, the workload class; `relay pool donate | pause | withdraw --now/--finish`; refusal where limits can't be enforced | PR 2 | An offer is refused without a donate grant; pause stops new tasks, not the running one; both withdraw choices journalled |
| **4** (= W3 core; built first, see above) | The child-process worker in its scope; `file.inspect`; live CPU and memory figures; outputs back through the outbox; `relay work stop` | PRs 2, 3 | The task runs, its measured CPU share stays within the offer, the result's hashes verify; stop takes effect within a second; a task over `max_seconds` ends TimedOut |
| **5** | The two-computer run below, with its results written into this document | PRs 1 to 4 | The run below passes on the two real computers |

W2's remaining work (retry, startup reconciliation, OutcomeUnknown
handling across restarts) is Reuben's stage 3, after the milestone; PR 2
keeps W2's journal so nothing runs twice in the meantime.

## The two-computer run (PR 5)

Run by Reuben on the laptop and the second computer; each line is
recorded as seen, never assumed.

| # | Step | Expected |
|---|---|---|
| 1 | Create, back up, invite, join, grant (steps 1 to 4 above) | The contributor appears in `relay pool show` with its grant |
| 2 | Donate 5% on the contributor | Accepted, or refused with the reason if limits can't be enforced |
| 3 | A third, uninvited Relay device submits to the contributor | Refused; nothing fetched |
| 4 | Submit the 1 GB file from the laptop; approve on the contributor | Runs; both `relay work status` show Running |
| 5 | Watch the contributor's CPU (its `status`, and `top`) | Workshop's share at or below 5% plus the margin; the computer stays usable |
| 6 | Let it finish | The laptop shows Done, the report's SHA-256 matches `sha256sum` of the file |
| 7 | Submit again; stop it on the contributor mid-run | Cancelled (worker) on both sides within seconds |
| 8 | `relay pool pause`, then submit | Refused as paused; nothing queued |
| 9 | Revoke the contributor on the laptop, then submit | Refused on the laptop before sending; the contributor also refuses |

## Open questions

- The second computer: the GTX 1060 box is assumed; any Linux machine
  with user systemd and cgroup v2 works.
- Where approval happens when the contributor is headless: the
  contributor's CLI, as W0 says, for this milestone.
