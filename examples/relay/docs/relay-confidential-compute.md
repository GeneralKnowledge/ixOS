# Workshop confidential compute (C0)

Status: C0 security specification, 2026-11-29. A research track; nothing
here is built. Reuben's architecture of 2026-11-29 is the basis, checked
against the Relay code on main and the [Workshop
specification](relay-workshop.md). It doesn't change Workshop's W1 to W7,
which stay on the person's own devices with the ordinary (Standard)
profile. It is what would make W8 (other people's devices) safe, and it
waits for evidence before it becomes a commitment
([open-ended design principles](relay-open-ended-design-principles.md)).

## Decisions (Reuben, 2026-11-29)

1. **The contributor must not see the work:** not the person who owns the
   computer, and not its operating system or administrator.
2. **Any ordinary device may contribute,** a PC, a laptop or a phone, so
   the design can't rely on trusted hardware.
3. **Privacy before speed.**

So Workshop's confidential mode is **untrusted compute**. Fully
homomorphic encryption (FHE) and secure multi-party computation (MPC) are
the core mechanisms. A trusted execution environment (TEE) is optional
extra assurance or speed, never the default assumption, since most
consumer machines don't have one and GPU support is narrower still.

## What Workshop promises, and what it doesn't

Relay's first confidential promise is narrow and exact:

> A contributor can't read a confidential task's input, its intermediate
> values or its result, and never holds the owner's decryption key.

It does **not** promise:

| Not promised | Why |
|---|---|
| That the contributor can't tell what kind of work it is | Ordinary FHE hides the data, not the computation: the worker knows which circuit it evaluates. Function privacy is a research item (C6) |
| That nothing leaks through metadata | Run time, input and output sizes, memory, CPU and traffic patterns are visible to the contributor. Minimised and documented, not hidden |
| That the work gets done | A contributor can refuse, disconnect or withhold. Encryption isn't availability |
| That the result is right | A signature proves who sent it, encryption hides it; neither proves the computation was done correctly. Redundant evaluation first, verifiable computation later |
| That an output can't reveal its input | The owner decides what the result discloses: an output policy, below |

The app says exactly which properties a task got, per task, and never
calls a task "private" without naming them.

## Threat model

**Contributor (the worker device's owner):** owns and controls the
machine, its operating system, its memory, disk, logs and network. May be
curious or actively malicious: inspect everything, change the worker,
replay, return wrong answers, collude with other contributors, disconnect.

**Owner (the task's requester):** trusted with its own data and keys.

**Relay's servers (relay, lookup, mailbox):** never see plaintext, as
today. Device connections are already encrypted end to end (iroh), the
mailbox holds only sealed items (N3).

| Objective | How |
|---|---|
| Input confidentiality | Encrypted (FHE) or secret-shared (MPC) on the owner's device before anything leaves it |
| Key confidentiality | The decryption key never leaves the owner; workers get only evaluation keys or shares |
| Intermediate confidentiality | Computed on ciphertext or shares only |
| Result confidentiality | Returned encrypted or as shares; decrypted or reconstructed only on the owner |
| In transit | iroh, as all Relay traffic |
| At rest | Workers store only ciphertext; the owner's keys live in the platform's secret store (below) |
| Replay | Workshop's task id, attempt and journal (W2), plus a manifest bound to the worker's endpoint id |
| Integrity | Signed receipts; redundant evaluation where chosen; malformed ciphertext refused |
| Revocation | The owner stops future work and releases no more keys; revoking a device works as today |

## Three modes

| Mode | Profile in code | Role | Contributor holds |
|---|---|---|---|
| A. Homomorphic | `PrivacyProfile::Homomorphic` | The core single-worker mode, built first | Ciphertext, evaluation keys |
| B. Multi-party | `PrivacyProfile::MultiParty` | Several independent workers; second | One share each |
| C. Trusted hardware | `PrivacyProfile::TrustedHardware` | Optional, later, never assumed | Plaintext inside an attested enclave |
| (Ordinary) | `PrivacyProfile::Standard` | W1 to W7, your own devices | Plaintext |

The profile enum is already on every capability's descriptor (W1, PR
#507); only `Standard` is built. **There is no fallback:** a task that
asks for a profile the worker doesn't offer is refused, and an owner
never accepts a result reporting a weaker profile than it asked for.
Choosing a weaker profile is a new decision by the owner, never a retry.

### Mode A: FHE

The owner encrypts locally; the worker evaluates an **approved
computation** on ciphertext and returns ciphertext; the owner decrypts.
FHE doesn't run existing software unchanged: a computation must be
written in the operations its scheme supports (CKKS for approximate
arithmetic on vectors, BFV/BGV for exact integers, TFHE/FHEW for boolean
and lookup-table functions). So confidential capabilities are a short
catalogue of built-in workloads, each a descriptor with a version, the
same as `file.inspect`, never an uploaded program.

### Mode B: MPC

The owner splits the input into shares, one per worker; the workers run a
protocol together and return result shares that only the owner
recombines. Rules:

- At least three workers, with the collusion threshold stated per task
  (for example "safe unless two of three collude").
- Workers must be **independent trust domains**. Three devices of one
  person are one domain. Relay knows who a device belongs to
  (`SavedDevice::person`, and My Devices' introducer); MPC uses that to
  refuse placing two shares with one owner. Until W8 every device is the
  person's own, so on own devices MPC is a test of the mechanism, not a
  privacy gain, and the app says so.
- Malicious-secure protocols for sensitive tasks where the cost allows.

### Mode C: TEE (optional, later)

Attested enclaves (Intel TDX, AMD SEV-SNP) where a worker has one, used as
extra assurance or speed. Mostly servers, rarely laptops, and confidential
GPU support is limited to a few data-centre cards. Not built before A and
B are proven.

## The output policy

Every confidential task carries what its result may reveal and to whom:
recipient (the owner only, by default), largest output size, and whether
the worker may learn anything from the result (never, by default).
Cryptography can't stop an owner from asking for a result that discloses
its input, so the policy is explicit and shown before submitting.

## Built from what exists

| Need | From | Note |
|---|---|---|
| Identity, trust, grants | `trust.rs`, `capability.rs`; `work:` grants (W1) | A confidential capability is granted like any other |
| Discovery | `forge-relay/work/1` catalog (W1) | Descriptors carry their profile; later the scheme and parameter sets too |
| Task record, journal, no reruns | W2 (`work_tasks`, `work_events`) | The privacy section lives in the task body |
| Moving ciphertext | iroh-blobs, as task inputs and outputs | Ciphertexts and evaluation keys are large; the outbox already moves big blobs resumably |
| Signed receipts | The device's iroh key (Ed25519), which already proves who is who on every connection | A stored receipt is signed with it, so it can be checked after the connection is gone |
| MPC workers talking to each other | A new protocol on the same iroh endpoint, or MP-SPDZ's own sockets carried over iroh the way `relay web` already carries a loopback port (`web.rs`) | Never its own open ports or transport (the 2026-11-21 constraint) |
| The owner's keys | The iPhone Keychain, as for the device key (#348); on Linux a file in Relay's data directory (0600), as `device.key` is today | Headless Linux has no OS secret store by default; an encrypted file needs a passphrase. C0's open question |

**Not** taken from Reuben's list yet: separate tables for profiles,
capabilities, disclosure policies and verification records. A task's
privacy section, policy and receipt fit in its body, as W2 keeps the rest;
one table, `work_crypto_sessions`, comes when MPC (C4) needs session
state across restarts. Keys and shares never go into `relay.db`.

## Libraries, honestly

Relay owns orchestration, permissions, lifecycle and policy, and never
its own cryptography.

| | Candidate | What C0 must check |
|---|---|---|
| FHE | OpenFHE (C++, BSD-2) | It is C++: a Rust worker needs a binding (an early `openfhe` crate exists) or a separate worker process. Cross-compiling it for iOS through xtool is unknown |
| FHE, Rust | tfhe-rs (Zama) | Native Rust and TFHE only; its licence allows non-commercial use, and commercial use needs a patent licence from Zama, which matters for a product Reuben may sell |
| FHE, owner on iPhone | Apple's swift-homomorphic-encryption (BFV, Apache-2.0) | Swift, iOS and Linux. Its ciphertexts aren't OpenFHE's, so owner and worker would need the same library |
| MPC | MP-SPDZ | Research software; its own docs warn against assuming a production security review. It runs its own TCP between parties (to be carried over iroh) |

So the first prototypes stay **out of the Relay app**: a spike crate or
binary beside `examples/relay/spike`, so a C++ dependency never enters the
iPhone build until C0's numbers justify it.

## What it costs: the feasibility questions C0 answers

Measured on Reuben's own machines (the laptop's CPU, the GTX 1060 box's
CPU), CPU only:

1. **Time:** an encrypted sum, a dot product of 1,024 values, and a cosine
   similarity against 1,000 stored vectors (CKKS), against the same in
   plaintext.
2. **Size:** ciphertext per input, evaluation keys (rotation keys can run
   to hundreds of MB), and the result. That decides whether keys are made
   per task (Reuben's rule, safest) or per owner and worker for a short
   period (much less to send), which is a trade-off to decide on numbers.
3. **Memory** at 128-bit security, which decides which devices may
   advertise a confidential capability at all.
4. **Owner side on the iPhone:** whether encrypting and decrypting there is
   practical, or the phone hands the owner's role to one of the person's
   own computers (which is then trusted with the plaintext, as it is
   today).

AI is a limit to state plainly: encrypted inference of a 4B to 8B
language model on ordinary laptops isn't practical. Feasible first
experiments are small: encrypted vector similarity (private search over
your own embeddings), scoring and classification, small neural networks,
each checked against a plaintext baseline.

## Non-negotiable rules (each becomes a test)

| Rule | Test |
|---|---|
| No plaintext fallback | A task asking for Homomorphic to a Standard-only worker is refused, not run |
| No owner keys on workers | The worker's disk and memory dump hold no secret key (searched for by its bytes) |
| No sensitive logs | Logs, journal and crash reports hold counts and states only (already Relay's rule 5) |
| No plaintext crash dumps | Core dumps off for the worker process |
| No unrestricted execution | Only built-in workloads by name and version; no shell, scripts or uploaded programs |
| No implicit output release | Only the owner decrypts; the result never goes anywhere else |
| No silent downgrade | A weaker profile needs a new task from the owner |
| No share co-location | Two shares of one computation never go to one owner's devices (C4) |
| No endless sessions | Abandoned tasks and sessions expire (Workshop's deadlines and 30 days) |
| No unverifiable claims | Each task records which properties it actually got |

Attacks to try: reading the worker's memory and files; capturing traffic;
replaying a task; returning corrupted or substituted ciphertext; running a
different computation; dropping out of an MPC session; two MPC workers
colluding; cancelling mid-run; the owner restarting; one task reaching
another's artifacts; collecting a result after revocation; malformed
ciphertext and oversized keys sent to parsers.

## Roadmap

A separate experimental track; it doesn't delay Relay's device, identity
and delivery work, or Workshop's W1 to W3.

| Stage | Work | Exit |
|---|---|---|
| **C0** | This specification; benchmarks of the four questions above; library and licence choice | Numbers on Reuben's machines, and a written choice of library and first workload |
| C1 | Standalone FHE prototype (spike, not the app): encrypt on device A, compute on B, decrypt on A, compare with plaintext | Two Linux devices; B never holds the secret key |
| C2 | Into Workshop: the Homomorphic profile on a real capability, the task lifecycle, ciphertext as blobs | Confidential tasks managed like any other, needing W2 and W3 first |
| C3 | Hardening: signed receipts, task binding, malformed input, limits, no-fallback tests | The rules table above, all as tests |
| C4 | MPC prototype (MP-SPDZ behind an adapter, over iroh), three parties | A three-device computation; dropout and collusion tested |
| C5 | Privacy-aware choice of device (with Workshop W7) | Only devices meeting the profile are offered |
| C6 | Research: function privacy, verifiable computation, threshold FHE, GPU acceleration, optional TEE | Written findings |

## The first end-to-end test (end of C1)

Two of the person's Linux devices, treated as if neither trusts the other.

1. A makes a numeric input and encrypts it (the chosen library).
2. A sends the computation's name and version, the ciphertext and the
   evaluation keys to B.
3. B computes and returns ciphertext with a receipt signed by its device
   key.
4. A checks the receipt, decrypts, and compares with the plaintext result.

Passes when: B never had the secret key; B's disk holds no plaintext
input; a capture of the traffic shows none (it is iroh-encrypted anyway,
so the capture is taken inside B's process); B's logs hold no values; a
flipped byte in the returned ciphertext is detected; restarting either
side loses or duplicates nothing (after C2, through W2's journal).

## Not building

A marketplace or payments; encrypted shell or encrypted virtual machines;
distributed GPU memory; splitting a language model across other people's
machines; our own cryptography; a promise that every task is invisible to
everyone; a required TEE.

## Open questions

- Owner keys on headless Linux: a passphrase-protected file, or the
  owner role only on devices with a secret store.
- Per-task keys against the size of evaluation keys (answered by C0's
  numbers).
- Which first workload is worth having for its own sake: encrypted
  similarity search over your own notes' embeddings is the current
  favourite.
