# Architecture overview

Relay is a personal distributed computer environment: independent machines
that discover one another, share what they are allowed to share,
coordinate work and operate together, while each keeps its own operating
system and stays usable on its own. This page is the map. The models it
names have their own pages:
[devices](device-model.md), [resources](resource-model.md),
[execution](execution-model.md), [threats](../security/threat-model.md),
and the [roadmap](../roadmap.md).

## The environment

```
                  ┌───────────────────────────────┐
                  │ Relay Control (iPhone)        │  monitoring and
                  │ desktop app, CLI              │  administration
                  └──────────────┬────────────────┘
                                 │ authenticated management interface
┌────────────────────────────────┴─────────────────────────────────────┐
│ Relay Core (a daemon on every computer, one shared Rust core)        │
│ Identity · Connectivity · Resources · Execution · Persistence ·      │
│ Management                                                           │
└───────┬──────────────────┬─────────────────┬────────────────┬────────┘
  laptops, desktops   home server,      CPU and GPU      remote machines
                      storage           capacity         you authorise
```

The iPhone is a first-class management client, not a runtime dependency:
the environment works with every phone switched off. It never schedules or
executes work.

## Six subsystems

These are conceptual boundaries. Today they live in one crate,
`relay-core`, as modules; they become crates only when a boundary needs
enforcing (see [The code](#the-code)).

| Subsystem | Does | Today in `relay-core` |
|---|---|---|
| **A. Identity and membership** | Device identities, the owner, pairing, names, trust, grants, revocation | `trust.rs`, `capability.rs`, the device key (`device.key` 0600 on Linux, the Keychain "this device only" on iPhone), word-code pairing (`code.rs`), the introducer (My Devices). No owner identity yet: see [device-model.md](device-model.md) |
| **B. Connectivity** | Discovery, direct and relayed connections, health, reconnection, delivery of messages and events, availability | iroh endpoints (`node.rs`), Bonjour/mDNS `_forgerelay._udp`, Relay's own relay and lookup servers (`resolver.rs`), presence (`presence.rs`), `forge-relay/device/1` (`device.rs`), the outbox with backoff (`outbox.rs`), the encrypted mailbox (`mailbox*.rs`) |
| **C. Resource management** | What each device offers (CPU, memory, GPU, storage, network, availability, power), the owner's limits, local enforcement | Not built. A device's `Status` already states its name, platform and `offers` (read-only, a claim). Workshop W1 adds capability descriptors. See [resource-model.md](resource-model.md) |
| **D. Execution and scheduling** | Tasks: id, requirement, budget, inputs, outputs, permission, lifecycle, cancellation, outcome. A simple single-task scheduler | Workshop W1/W2 (open PRs): grants, the catalog, the task record, journal and state machine. See [execution-model.md](execution-model.md) |
| **E. Persistence and storage** | Membership, grants, tasks, events, allocations, storage locations, sync state, all durable per device | `relay.db` (SQLite through forge-storage), one transaction for what belongs together (`store.rs`). Each device keeps its own; there is no central copy |
| **F. Management and observability** | Device status, resource use, running tasks, network and storage health, permission changes, errors and recovery | `relay status`, `relay devices`, `relay history`, the local socket `relay.sock` (0600) the CLI talks to the running daemon through, `StatusAsk`/`Status` between devices, logs through forge-runtime (no content) |

## The software

**One daemon per computer, a modular monolith.** All six subsystems run
in one process: today that process is `relay listen`, which owns the data
folder, keeps the endpoint up, takes what trusted devices send and
delivers what waits for them. Other `relay` commands talk to it over
`relay.sock`. Making it a proper service (started at login or boot,
restarted on failure) is M0. Services split only when isolation or scale
demands it; a tool worker's child process (W5) is the first real split.

**Local-first.** Each device's state is its own `relay.db`. A device that
loses every connection keeps working and keeps its history; what it owes
others waits in the outbox.

**No mandatory coordinator.** Devices talk directly. Relay's relay and
lookup servers only help devices find and reach each other away from home,
and a device can run with them off (Connections: Private or This Network
Only).

**One protocol.** Every client, the daemon, desktop, CLI and iPhone,
speaks the same protocols over iroh:

| Protocol (ALPN) | Carries |
|---|---|
| `forge-relay/device/1` | Between trusted devices: messages, files, status, AI asks, group updates, and (W2) task submissions and results through the outbox |
| `forge-relay/work/1` | Live work traffic: the catalog, task status, watching progress (Workshop W1, open PR) |
| `forge-relay/web/1` | Sites over Relay (a granted device opens another's localhost site) |
| `forge-relay/room/1` | A chat server's HTTP API over iroh |
| `forge-relay/mailbox/1` | Depositing and collecting encrypted items at a mailbox server, for a device that is away |
| `forge-relay/code/1` | One-off word-code transfers, with a PAKE keyed by the code |

**Management goes through an authenticated interface, never the
database.** Locally that is `relay.sock` (owner-only file permissions).
From another device, including the iPhone, it is a request over
`forge-relay/device/1` from a trusted device that holds a management grant;
today the read-only `StatusAsk` is the only one. No client opens another
device's `relay.db`.

## The code

Reuben's destination layout, kept as the direction, not built ahead of
need:

```
apps/   relay-daemon  relay-cli  relay-desktop  relay-iphone (+ relay-android)
crates/ core  identity  network  membership  permissions  resources
        scheduler  execution  storage  events  api
protocols/  identity  discovery  resources  tasks  events
tests/  integration  networking  recovery
```

What exists at the move: `crates/core` (all of today's Rust),
`crates/messaging`, `apps/relay-iphone`, `apps/relay-android`. A
subsystem leaves `core` for its own crate when one of these is true:

- a second binary needs it without the rest (the desktop app linking the
  management API, a worker process linking execution only);
- the boundary is security-relevant and should be enforced by the
  compiler (identity and key handling, permissions);
- its tests or build time hold the rest back.

`protocols/` starts as written specifications of the wire messages,
generated from or checked against the Rust types, when a second
implementation (desktop in another language, a third party) needs them.

## Where the existing features fit

Relay already does more than the six subsystems: word-code transfers,
chats and groups, files to a trusted device, sites over Relay, an
encrypted mailbox, asking another device's language model. They stay,
unchanged, as capabilities that use the foundations: messaging and files
use connectivity and persistence; sites and asks are grants (subsystem A)
on top of connections (B). The Workshop is subsystems C and D, not a
separate product.
