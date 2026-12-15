# Relay

**Your devices are one computer environment.**

> Draft of the README of `GeneralKnowledge/relay`. It lives in ixOS until
> the move ([migration/ixos-extraction.md](migration/ixos-extraction.md)),
> which puts it at the root of the new repository. Its links are relative
> to `docs/` while it is here; the move's "Stand alone" commit prefixes
> them with `docs/`.

Relay is a personal distributed computer environment. Your laptop, your
desktop, a home server, a remote machine and your iPhone each keep their
own operating system and stay usable on their own. Relay runs across them
and gives them one shared identity, one way to find and reach each other,
a model of what each can offer, a way to hand work from one to another, and
a record of all of it that survives disconnections and restarts.

## What Relay is

- A daemon on each computer, with one shared Rust core.
- An owner who decides which devices belong, and what each may use on
  another.
- Direct, encrypted connections between your devices (iroh), relayed only
  when a direct path doesn't exist.
- *(Planned, M2)* Resources that a device advertises and **enforces
  itself**: advertised capacity is never permission to use it.
- *(Planned, M3 and M4; parts in review)* Tasks with an id, a budget,
  inputs, outputs, a permission, a lifecycle and a recorded outcome.
- A management experience: CLI and desktop first, then an iPhone client
  for monitoring and administration.

## What Relay isn't

- Not an operating system. It doesn't replace the ones you have.
- Not a cloud. There is no central server it depends on; each device keeps
  its own state and works on its own.
- Not a remote shell, a container orchestrator, a distributed filesystem or
  a compute marketplace.
- Not a distributed AI project. AI inference, confidential computing,
  FHE/MPC and pools of strangers' machines are future capabilities that
  build on the foundations; they don't define them.

## Principles

1. **Personal ownership.** The owner controls the environment.
2. **Local autonomy.** Every device stays useful on its own.
3. **Explicit permission.** Sharing is opt-in and revocable.
4. **No central dependency.** No permanent server is required.
5. **Resource transparency.** You can see what your machines are doing.
6. **Fault tolerance.** Disconnections and restarts are normal.
7. **Security by default.** A device exposes only what was authorised.
8. **Extensibility.** AI, storage, services and other workloads share the
   same foundations.
9. **Platform independence.** Linux first; other systems follow.
10. **No unnecessary reinvention.** Established networking (iroh),
    cryptography and storage (SQLite).

## Where things are

| Path | What |
|---|---|
| `crates/core` | The `relay-core` crate: identity, trust, connections, the outbox, the database, messaging, the UniFFI API, and the `relay` command (`--features cli`) |
| `crates/messaging` | The chat engine, chat server and its terminal client (from ixOS's Chat) |
| `apps/relay-iphone` | The SwiftUI iPhone app (built with ixOS's `forge`, hosted in Device Lab) |
| `apps/relay-android` | The Android app |
| `docs/` | [Architecture](architecture/overview.md), [security](security/threat-model.md), the [roadmap](roadmap.md), and the history of each part |
| `verification/` | Lean models |
| `research/` | Spikes |

Later, when there is a reason: `apps/relay-daemon`, `apps/relay-cli`,
`apps/relay-desktop`, and the subsystem crates in
[the overview](architecture/overview.md#the-code). Not before.

## Status

Relay began on 2026-11-14 as an example app in
[ixOS](https://github.com/GeneralKnowledge/ixOS), absorbed ixOS's Chat on
2026-11-17, and passed its 1.0 foundations run on an iPhone and a Linux
laptop on 2026-11-21. Its history came with it. The current milestone is in
the [roadmap](roadmap.md).

## Building

Linux first. Rust 1.91 or newer.

```bash
cargo test --manifest-path crates/core/Cargo.toml
cargo build --release --features cli --manifest-path crates/core/Cargo.toml
crates/core/target/release/relay listen
```

The iPhone app builds on Linux with ixOS's `forge` and xtool
(`FORGE_WORKSPACE` set to an ixOS checkout).

## Licence

MIT OR Apache-2.0.
