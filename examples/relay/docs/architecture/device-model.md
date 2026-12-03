# Device model: devices, identities and membership

Subsystem A of the [overview](overview.md). What a device is to Relay, how
it joins the owner's environment, and what being a member does and doesn't
allow.

## A device

Every Relay installation is a device with:

| Part | What | Where it is today |
|---|---|---|
| Identity | An Ed25519 key; its public half is the device's iroh endpoint id, which is also its address | `device.key` (0600) on Linux; the iPhone Keychain, "this device only", so a restored phone is a new device |
| Name | Chosen by its owner (`relay name`), shown to others | `relay.db` |
| Platform and metadata | What it says about itself: name, platform, what it offers | `Status` over `forge-relay/device/1`; a claim, read-only, grants nothing |
| State | Its own `relay.db`: the devices it knows, grants, deliveries, history, conversations, (W2) tasks | Local only. No other device reads it |

A device is independently useful: with no other device reachable it still
starts, keeps its identity and history, and queues what it owes others.

## Knowing another device

Each device keeps its own record of every device it knows (a
`SavedDevice`):

| Field | Meaning |
|---|---|
| trusted / revoked / forgotten | Trusted devices connect; a revoked device is refused for good (a code never restores it, only the owner trusting it afresh); a forgotten one is off the list |
| `grants` | Capabilities this device may use **here**, one by one (`sites`, AI asks, and from Workshop W1 `work:<capability>`). Trust alone grants none |
| `introduces` / `sees_devices` | My Devices: an introducer's trusted devices are offered here, its revocations applied here (marked "revoked by") |
| `person` | Set when the device belongs to someone else (a contact's phone): it can message, but can't be given work grants |
| `mine` (Workshop W1, open PR) | The owner's explicit mark that this is one of their own devices; required, and checked in Rust, before any work grant |

**Pairing** happens after a word-code transfer, when the pairing policy is
Ask (the default) or Automatic: both sides are asked "Trust this device?"
and learn each other's names. The introducer then spreads trust among the
owner's devices so it is given once, not on every pair.

## The owner

Relay has no owner identity yet. Ownership today is the sum of each
device's local decisions: which devices it trusts, which it marks
`mine`, what it grants. That works for two or three devices and gets
tiring and inconsistent past that: revoking a stolen laptop means revoking
it on each device (the introducer helps, but only where it is on).

**Proposal (owner's decision):** an **environment key** that speaks for the
owner, using the authority model already built for the compute pool (P1,
PR #514): an Ed25519 key kept on one of the owner's computers (0600, plus
an encrypted offline backup; losing both means making a new environment),
which signs:

- **membership:** "device X belongs to this environment", with an expiry,
  renewed while the device is in good standing;
- **revocation:** "device X is out", which every member applies;
- **grants:** "device X may use capability C on device Y", which Y still
  checks against its own limits and may refuse.

Each device keeps the environment's public key and the signed statements
in its own `relay.db`, so membership works with the key's holder offline.
Devices that are not members (a friend's phone) keep today's pairwise
trust.

## Rules that don't change

1. **Joining grants nothing.** Membership lets a device connect and be
   seen. Every resource or capability is a separate grant, off by default.
2. **The device has the last word.** A grant, signed or local, is
   permission to ask; the device enforces its own limits and may refuse.
3. **Revocation wins.** A revoked device is refused at connection, its
   running work is cancelled, and nothing from it is accepted after.
4. **Origin is the connection.** Who sent something is the authenticated
   endpoint it came over, never a field the sender writes.
5. **Keys stay home.** A device key never leaves its device (on the
   iPhone, not even in a backup).

## What M0 and M1 need from this model

- M0: identity created on first start, name, durable state, `relay
  status` reporting it: all exist. Documented here.
- M1: pairing, trust and reconnection without re-pairing: exist (trust is
  durable; a reconnect needs nothing from the owner). M1 proves it
  between two computers.
- The environment key is not needed for M1. It comes in when there are
  more than two devices to manage, at the latest before M5's permission
  management screens.
