# Threat model: trust boundaries and permissions

For Relay as an environment of the owner's devices (M0 to M5). Detail for
specific parts lives with them: delivery and mailbox in
[relay-mailbox.md](../relay-mailbox.md), Workshop tasks in the Workshop
specification's own threat model (ixOS PR #505). This page is the whole
picture, and the place a new capability starts its security review.

## What we protect

| Asset | Why it matters |
|---|---|
| Device keys | A device key *is* the device: whoever holds it is trusted as that device |
| The environment key (proposed, [device model](../architecture/device-model.md#the-owner)) | Speaks for the owner: admits and revokes devices |
| Trust records and grants | Decide who may connect and what they may use |
| Content: messages, files, task inputs and outputs | The owner's data |
| Compute, storage and network of each device | The owner's machines; a contributor's comfort (battery, heat, noise) |
| Metadata: which devices exist, who talks to whom, when they're online | Reveals the owner's life even without content |

## Who could act against it

| Actor | Can | Can't (by design) |
|---|---|---|
| A stranger on the same Wi-Fi | See that a Relay device advertises `_forgerelay._udp`; try to connect | Connect to a trusted-device protocol (refused at connection); join a word-code transfer without the code (a wrong guess ends the code) |
| A network attacker | Observe and drop traffic | Read or alter it: iroh connections are authenticated by endpoint key and encrypted (QUIC/TLS) |
| Relay's relay, lookup and mailbox servers (or whoever runs them) | See which endpoints connect, when, and how much; hold encrypted mailbox items | Read content (end-to-end encrypted, HPKE for mailbox items); impersonate a device |
| A trusted person's device | Message, send files; what it's granted | Get work grants (`person` devices are refused) or see the owner's other devices unless granted |
| One of the owner's devices, compromised | Everything that device is granted elsewhere; read its own `relay.db` and key | Read other devices' databases; widen its own grants (grants are set on the granting device) |
| A requester sending work | Ask for tasks it is granted | Run arbitrary code or name paths on the worker; exceed the worker's limits |
| A malicious input file | Exercise the worker's parser | Escape the work room (bounded parsers, size limits; tools only under a real boundary) |
| The iPhone app | What the owner does through it | Schedule or execute work; open another device's database |
| A dependency (supply chain) | Run in-process | (Mitigated, not prevented: few dependencies, pinned versions, `cargo deny` in the new repository's CI, no unsafe Rust in Relay's own code) |

## Trust boundaries

1. **Device ↔ network.** Every connection is authenticated by endpoint
   key. The trusted-device protocols (`forge-relay/device/1`, `web/1`,
   `work/1`) refuse a revoked endpoint, and any endpoint that isn't
   trusted, at connection, with one restricted exception: on
   `device/1`, an unpaired contact who shares a group with this device is
   accepted with group-only rights (the group path and nothing else). A
   device becomes trusted in one of two ways:
   - **Pairing**, with its own control: `forge-relay/code/1` serves only
     whoever holds the current word code (a PAKE keyed by it; a wrong
     guess ends the code). Trust then follows only if the owner says yes,
     except that under the Pair Automatically policy a successful code
     transfer restores a device the owner had *forgotten* without asking
     again.
   - **Introduction**: a trusted device with the introduces right offers
     the devices it trusts, and the owner accepts or declines each offer,
     with no code transfer with the new device.

   A revoked device is never restored automatically, by a code or an
   introduction; only the owner can trust it again.
2. **Device ↔ device.** Trust lets a device connect; it grants nothing
   else. Each capability is a separate grant on the device being used.
3. **Owner ↔ device.** The owner's decisions are made on the device they
   affect (or, with the environment key, signed by it); a remote request
   can't change a device's own limits.
4. **Daemon ↔ local management.** `relay.sock` is owner-only (0600) in the
   data folder; anything that can open it is the owner.
5. **Daemon ↔ work.** Every task, built-in ones included, runs in its
   own child process and memory domain, in its own cgroup with per-task
   limits ([resource model](../architecture/resource-model.md#enforcement-for-real)).
   Built-in workers run reviewed code with no path parameters; a worker
   that runs a tool also needs a real OS boundary (a dedicated user or
   bubblewrap), or isn't offered.
6. **Device ↔ Relay's servers.** Servers carry and find; they never
   decide trust and never hold readable content.

## Known gaps (to close in the roadmap)

| Gap | Today | Plan |
|---|---|---|
| A stolen laptop | Its `device.key` (0600) is usable by whoever has the disk; each other device must revoke it (the introducer spreads it) | Full-disk encryption is the owner's first defence; the environment key makes revocation one act (M5 at the latest) |
| No owner identity | Ownership is per-device decisions | Environment key, [device model](../architecture/device-model.md#the-owner) |
| Task isolation isn't built yet | No task workers run yet (the task record is in review, Workshop W2) | Every task in its own process and cgroup from the first worker (M2, M3); a worker process never gets the device key |
| Resource limits aren't enforced yet | No Relay work runs except AI asks (one at a time, off by default) | cgroup v2 limits, measured (M2) |
| Metadata at Relay's servers | Visible to the operator | Private / This Network Only modes skip them; self-hosting is supported |
| The management interface between devices | Read-only `StatusAsk` only | Management requests become grants, logged on the device that obeys them (M5) |

## Rules every new capability follows

- Off by default, granted per device, revocable, and refused for
  revoked devices at once.
- Origin is the authenticated connection, never a field in the message.
- Content never in logs (counts and states only).
- A limit the system can't enforce isn't offered.
- Each boundary claimed gets a test that tries to cross it.
