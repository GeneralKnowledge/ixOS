# Roadmap: M0 to M5

Relay builds the environment in layers, with a working demonstration at
each step ([overview](architecture/overview.md)). The first major
engineering goal is **M1: two devices forming a working environment.** Not
the scheduler, not AI, not the iPhone dashboard.

A naming note: Relay 1.0's "M1" (reliable trusted-device delivery) and "M2"
passed on 2026-11-21 and keep those names in their own pages. From the
move onward, M0 to M5 mean the milestones below.

Each milestone starts from what already exists. Relay isn't starting
again: most of M0 and M1 is built and proven between an iPhone and a Linux
laptop. What's new is proving it between computers, running as a service,
and the parts that make it a computer environment (M2 onward).

## M0: Relay foundations

Establish the standalone project and its core contracts.

| Item | State |
|---|---|
| The standalone repository, building and testing on its own | The move ([migration/ixos-extraction.md](migration/ixos-extraction.md)) |
| Device identity and membership model | Written: [device-model.md](architecture/device-model.md). The environment key is proposed there, not built |
| The daemon's responsibilities | Written: [overview](architecture/overview.md#the-software). `relay listen` is the daemon; to do: a systemd unit (`deploy/relay.service`) so it runs at boot and restarts on failure, and `relay status` saying whether the service runs |
| Protocol for device status and resource announcements | Status exists (`StatusAsk`/`Status` on `forge-relay/device/1`); to do: write it down under `protocols/`, and the resource report's shape from [resource-model.md](architecture/resource-model.md) |
| How local state is persisted | Decided and built: `relay.db`, SQLite, one transaction for what belongs together |
| Security boundaries between owner, device and resource permissions | Written: [threat-model.md](security/threat-model.md) |
| The management interface | `relay.sock` (0600) exists; to do: document its requests and answers as the local management API |

**Acceptance:** one Relay installation starts, creates its identity,
stores its configuration and reports its status through the CLI. Expected
to pass on today's code; checked on a fresh Linux machine as M0's first
task, then again as a service.

## M1: Two devices connected

| Item | State |
|---|---|
| Pair a second device | Built: word code, then "Trust this device?" (works headless from the CLI) |
| Discover peers | Built: mDNS/Bonjour on the network; Relay's lookup server away from it |
| Authenticated connections | Built: iroh, by endpoint key |
| Exchange device status | Built: `relay status <device>` |
| Connected and disconnected states | Partly: presence (nearby / reachable / offline) is inferred from the last connection. To do: a light periodic status exchange between daemons, so both sides see a disconnect within a stated time, and `relay devices` / an event when it changes |
| Reconnect after a network interruption | Trust is durable, so no re-pairing is ever needed; the outbox retries with backoff. To do: a test that cuts the link and proves both states and recovery |

**Acceptance:** two machines discover each other, exchange status and
recover from a disconnect without manual re-pairing. Proved twice: an
automated test with two daemons in one process and a cut link
(`tests/networking`), and a real run between the Linux laptop and a second
computer (which one is Reuben's choice: the iMac, the Hetzner or the
Oracle server).

## M2: Resource awareness

| Item | Builds on |
|---|---|
| Collect CPU, RAM, storage, network, power information | New (Linux first: `/proc`, `statvfs`, sysfs) |
| Advertise permitted capacity | Workshop W1's capability descriptors and catalog (PRs #506, #507) |
| Apply and **enforce** local limits | New: cgroup v2 per task, measured ([resource-model.md](architecture/resource-model.md#enforcement-for-real)) |
| Publish availability changes | The M1 status exchange |
| Online but not accepting work | New availability state; Workshop W0.5's Stop now / Finish current (PR #513) |

**Acceptance:** one machine sees the other's available capacity, and the
donating machine enforces its own limits, measured: a CPU-bound test load
held to 5% (within a stated tolerance) over a minute.

## M3: Remote execution

| Item | Builds on |
|---|---|
| Submit a simple task, authorise it on the target | Work grants and the `mine` mark (W1, #506); approval on the worker |
| Execute a restricted task | `file.inspect` (Workshop W3): a text document in, a report out; built-in only |
| Return the result, cancel, record task history | The task record, journal and state machine (W2, #510); results through the outbox |

**Acceptance:** a task submitted on device A runs on device B within B's
limits and its result returns to A; both show the same final state. This
is the "Relay v0.1" demonstration (A requests, B contributes 5% CPU,
processes a text document, returns the result). The owner picks the
device; automatic choice is "first that fits" and comes after.

## M4: Persistence and recovery

| Item | Builds on |
|---|---|
| Persist tasks and events; recover after daemon restarts | W2's journal; `relay.db` transactions |
| Devices disappearing mid-task | Interrupted (never re-run by itself), OutcomeUnknown, reconciliation (W0 specification) |
| Retry safely; prevent duplicate completion | A redelivered submission never creates a task again; a retry is an explicit item that starts attempt n+1 only after attempt n is final; no (origin, task, attempt) starts twice ([execution model](architecture/execution-model.md#lifecycle)) |
| Useful failure information | The closed list of failures |

**Acceptance:** restarting either machine, at any point in a task, doesn't
corrupt the environment or lose task history (`tests/recovery`, plus a
real run that pulls the plug).

## M5: Management experience

| Item | Builds on |
|---|---|
| Desktop management interface | New. Its form (a native app, or a local web page served by the daemon on localhost) is decided at M5's start |
| Device dashboard, resource monitoring, task management | The status, resource report and task record from M1 to M4 |
| Security and permission management | Grants, `mine`, revocation; the environment key if adopted |
| iPhone monitoring and administration | The existing iPhone app's Devices screen grows Overview, Resources, Workloads, Activity and Security, using management grants over `forge-relay/device/1`. It manages; it never executes |

**Acceptance:** the owner manages the environment without a terminal.

## Where the existing work goes

| Existing work | Becomes |
|---|---|
| Identity, trust, pairing, My Devices | Subsystem A (identity and membership) |
| iroh connections, discovery, presence, the outbox, servers, mailbox | Subsystem B (connectivity) |
| Workshop W0 spec, W1 grants and discovery (#505 to #507) | Subsystems C and D: permissions, catalog |
| Workshop W2 task record and journal (#510) | Subsystem D, and M4's rules |
| Workshop W0.5 pool spec (#513) | Resource and contribution policy (M2's Stop now / Finish current); the pool itself after M5 |
| Pool P1 authority (#514) | Permissions and authority; the model for the proposed environment key |
| Confidential compute C0 (#508), Private AI (#509), RCC | Future security extensions, after M5 |
| Chats, groups, word codes, files, sites, AI asks | Capabilities on the foundations, kept as they are |

## Not in M0 to M5

Distributed AI inference, FHE and MPC, confidential GPU execution,
distributed filesystems, arbitrary remote shells, container
orchestration, automatic contribution from unknown devices, public compute
marketplaces, complex multi-node scheduling. Not rejected: future
capabilities that use the foundations rather than shape them.

## Decisions for Reuben

1. **Feature freeze for the messaging side** (chats, groups, sites, word
   codes, mailbox) during M0 to M5: bug fixes only. Recommended, so the
   foundations get the attention.
2. **The environment key**, reusing the pool authority from #514.
   Recommended, but not before M1.
3. **The second computer for M1's real run.**
4. **Workshop order:** finish and merge the open stack (#505 to #514) as
   it is; the two-device compute plan becomes the M2/M3 plan, written
   after M1 passes.
