# Workshop privacy tiers and confidential compute (C0)

Status: **deferred** (Reuben, 2026-11-29 16:12: research later; the
first milestone is two computers completing one ordinary task). C0
security specification, documentation only. Revised
2026-11-29 15:44 to Reuben's privacy-tier model, which makes tiered
privacy a **core principle of Relay Workshop** rather than a security
feature added later. Nothing here is built. It sits beside the
[Workshop specification](relay-workshop.md) and the compute pool
(W0.5, `relay-workshop-pool.md` in PR #513), and changes neither: P1 to P5 build
Tiers 0 and 1 exactly as agreed, and nothing in this document is a
dependency of theirs.

How contributors take part (the contribution model, low-usage profiles,
the contributor app and its privacy labels, and the AI research
programme): [relay-contributing.md](relay-contributing.md).

## What changed on 2026-11-29

The first version of C0 (earlier the same day) assumed any ordinary
device must be able to take confidential work, so it made fully
homomorphic encryption (FHE) and secure multi-party computation (MPC) the
core and a trusted execution environment (TEE) optional. The tier model
replaces that:

| Before | Now |
|---|---|
| Confidential work = FHE or MPC on any device | Confidential work = **Tier 2**, an attested TEE, on hardware that proves it has one |
| TEE optional, never assumed | TEE is the first-class confidential path; a device without one contributes at Tier 1 only |
| FHE and MPC the core, built first | FHE and MPC are **Tier 3, research**, for work where even hardware-backed trust isn't enough |
| "Any ordinary device may contribute" | Still true, at Tier 1. Tier 2 needs verified hardware |

Kept from the first version: the contributor must not see Tier 2 and
Tier 3 work; privacy before speed; no fallback; Relay never writes its
own cryptography; built-in workloads only.

## The four tiers

| Tier | Name | Who can see the work | Use for |
|---|---|---|---|
| **0** | Local only | Only the requester's own devices. Nothing goes to a contributor | Personal files, credentials, sensitive documents, anything that can't leave your devices |
| **1** | Standard donation | The contributor's device and its operator can inspect inputs and results. The worker is isolated, but isolation protects the donor, not the task | Public datasets, public models, non-sensitive inference, general compute |
| **2** | Confidential donation | Nobody outside an attested confidential environment: not the contributor, its operating system, its administrator, the pool authority or Relay's servers. Data and keys are released only after the environment is verified | Private inference and sensitive processing, on supported hardware and workloads |
| **3** | Cryptographic computation (research) | The worker computes on ciphertext or shares and never holds the data | Work where hardware trust isn't enough, where it is practical at all |

How the tiers map onto what exists:

- **Tier 0** is Workshop W1 to W7 today: tasks between the person's own
  devices, `PrivacyProfile::Standard`, placement limited to devices of the
  same person (My Devices). It is a rule about *where*, not a different
  worker.
- **Tier 1** is the pool's standard donation (W0.5, P1 to P5): the same
  Standard profile, placed on a donor, with the "Task content is visible
  to you" screens already in the pool specification.
- **Tier 2** is the profile that W1 named `TrustedHardware` (PR #507).
- **Tier 3** is the profiles named `Homomorphic` and `MultiParty`. Their
  code comments call FHE "the core confidential mode"; that wording is
  out of date and is corrected in the first C1 code PR, not here (C0
  stays documentation only).

A tier is a **requirement on the task**, set by the requester. A
worker's descriptor says which tiers it can provide; a worker meeting a
higher tier than asked may take the task (Tier 2 hardware can run a Tier
1 task), never a lower one.

## Five non-negotiable rules

Each is a test (see Acceptance tests).

1. **No silent downgrades.** A Tier 2 task never falls back to Tier 1
   execution, and a Tier 1 task never quietly runs at a lower tier.
   Running at a lower tier is a new task the requester creates, never a
   retry.
2. **The requester controls privacy.** The tier is in the requester's
   signed task record. A contributor can't lower it to receive work, and
   a result reporting a lower tier than asked is refused.
3. **Capability is verified.** A contributor's claim to have confidential
   hardware isn't enough: Tier 2 needs a fresh attestation the
   requester's device checks itself, every attempt.
4. **Explicit consent.** Both sides see the tier and what it means before
   anything is sent: the requester before submitting, the contributor on
   the approval screen of every task.
5. **Privacy follows the task.** Inputs, intermediate files, outputs, logs,
   crash reports and temporary artifacts all inherit the task's tier. A
   Tier 2 task's temporary file is as protected as its input.

## Threat model

Who can see what, per tier. "Sees" means can read the content, not merely
observe that work happens.

| Party | Tier 0 | Tier 1 | Tier 2 | Tier 3 |
|---|---|---|---|---|
| The requester's own devices | Everything | Everything | Everything | Everything |
| The contributor (the donor device's person) | Not involved | Inputs, outputs, temp files | Metadata only (below) | Metadata, ciphertext or one share |
| The contributor's operating system, hypervisor, administrator or malware (a **compromised host**) | Not involved | Everything the contributor sees | Metadata only, as long as the TEE and its attestation hold | Metadata, ciphertext or one share |
| The pool authority | Not involved | Who asked whom for what workload class; never content | The same | The same |
| Relay's servers (relay, lookup, mailbox) | Nothing; transit is iroh-encrypted | Nothing | Nothing | Nothing |
| Another task on the same donor | Not involved | Nothing (W2's per-task folders, the donor's isolation) | Nothing (separate confidential environment per task) | Nothing |

**Metadata always visible to a contributor:** that a task arrived, its
workload class and version, input and output sizes, run time, memory and
GPU use, and traffic timing. Tiers 2 and 3 hide content, not the fact of
the work. This is documented on the approval screens, not hidden.

**The trusted computing base (Tier 2).** TDX and SEV-SNP protect a
confidential *guest* virtual machine from the *host*: the host operating
system, hypervisor and administrator. They don't protect data from
software running inside the guest. So the guest's whole boot chain
(firmware, bootloader, kernel, init), its operating system, the runtime
and the built-in worker image are all part of what is measured and
trusted, and the accepted measurement covers all of them, not only the
worker. The trusted computing base is: the CPU vendor's hardware and
firmware, that measured guest stack, and the requester's own device
that verifies it. Anything else in the guest (a shell, an agent, a
debugging tool) is not allowed in the image. A compromised guest
component is outside Tier 2's protection; that is why the measurement
pins the whole image.

**What Tier 2 doesn't protect against:** a flaw in the TEE itself or its
vendor's signing keys (a published vulnerability revokes that hardware's
eligibility, below); physical attacks the vendor doesn't claim to resist;
side channels the vendor doesn't claim to close (cache and timing,
power and frequency, page-fault and memory-access patterns visible to
the host; TDX and SEV-SNP explicitly leave many of these to the guest
software); software inside the measured guest that is itself faulty; a contributor refusing,
withholding or delaying (encryption isn't availability); an output that
reveals its input (the output policy, below).

### The whole execution path

Tier 2 must protect the entire path, not only CPU memory. Each step
inherits the task's tier:

| Step | Requirement |
|---|---|
| Input transfer | Sealed to the attested environment's key (below); the host's Relay process only relays ciphertext |
| Host-side preprocessing | None outside the environment. Decoding, resizing, tokenising happen inside it |
| Temporary storage | Inside encrypted memory, or on disk encrypted with a key that exists only inside the environment and dies with the task |
| GPU transfers | Only to a GPU in confidential mode, attested together with the CPU environment, over encrypted transfer buffers. A GPU that can't be attested means the task runs CPU-only or not at all, never on a plain GPU |
| Logs and journal | Counts and states only (Relay's rule 5 already); nothing from inside the environment reaches host logs except the result envelope and the receipt |
| Crash dumps | Off for the environment; a crash reports a code, never memory |
| Output | Sealed to the requester's key inside the environment before it leaves |
| Clean-up | The environment is destroyed after the task; its keys with it |

## Protocol and task metadata

No new transport, identity or queue (the 2026-11-21 constraint). Tiers
ride on what Workshop already has:

- **Descriptor (work/1 catalog, W1):** each capability lists its
  `tiers` (today, Standard covers Tiers 0 and 1). A Tier 2 descriptor
  adds the TEE kind (`tdx`, `sev-snp`; `gpu-cc` for a confidential GPU)
  and the measurement of the built-in worker image it runs.
- **Task record (W2 body):** a `privacy` section signed with the
  requester's device key: the tier, the output policy, and, for Tier 2,
  the accepted measurements and the task's attestation nonce. The worker
  stores it unchanged; any change breaks the signature.
- **Receipt:** states the tier the task actually ran at and, for Tier 2,
  the attestation it was released under (its digest). The requester
  refuses a receipt whose tier is lower than its record.
- **Journal:** gains `attested`, `attestation_failed` and `keys_released`
  events, holding no values.

### The output policy

Every Tier 2 or Tier 3 task carries what its result may reveal and to
whom: recipient (the requester only, by default), largest output size,
and whether the contributor may learn anything from the result (never,
by default). No mechanism stops a requester from asking for an output
that discloses its input, so the policy is explicit and shown before
submitting.

## Hardware capability discovery and attestation

A device's descriptor is only a claim. For Tier 2 the requester verifies:

1. **Discovery:** the catalog says which devices *offer* Tier 2, so the
   person can choose (manual choice, as in W0.5). Offering isn't proof.
2. **Fresh attestation per attempt:** before any data moves, the
   requester sends a nonce bound to `(task id, attempt, worker's iroh
   key)`. The worker's environment returns an attestation report (an
   Intel TDX quote, an AMD SEV-SNP report; for a GPU, the GPU's own
   report alongside) whose report data contains that nonce and the
   environment's ephemeral public key.
3. **The requester checks, on its own device:** the vendor's signature
   chain up to the vendor's root; the TCB level against revocation (a
   vulnerable firmware level fails); the measurement against the
   accepted list for that workload and version; the nonce; and that the
   ephemeral key is the one inside the report.
4. **The pool authority may publish** accepted measurements and minimum
   TCB levels in its signed policy, as a convenience. It is never the one
   that verifies: the requester's device does (rule 3), so a compromised
   authority can't vouch for a bad worker.

Open: verifying vendor certificate chains and revocation lists offline
from Linux and iPhone, and whether NVIDIA's GPU attestation can be
checked locally or needs NVIDIA's service (which would tell NVIDIA a
check happened; to be decided before C2).

## Encryption and key release

- The requester makes a **fresh data key per task attempt**. Inputs are
  encrypted with it before leaving the requester's device.
- The data key is **released only after attestation passes**, sealed
  (HPKE, which relay-core already uses) to the ephemeral public key from
  the verified report. Without a passing attestation the worker holds
  only ciphertext.
- Inside the environment, outputs, intermediate files and the receipt are
  sealed to the requester's key before they leave.
- Keys never go into `relay.db`, logs or a backup; on the requester they
  live in the platform's secret store (Keychain on iPhone; on Linux a 0600
  file, as `device.key` is today).
- A new attempt is a new attestation and a new key; a released key is
  never reused.

## When confidential execution is unavailable or fails

| Case | What happens |
|---|---|
| No device offers the tier | The task can't be submitted. The app offers: wait, run it locally (Tier 0, which is never a downgrade), or cancel. It never offers a lower tier as a button on that task |
| Attestation fails (bad signature, revoked TCB, wrong measurement, stale nonce) | No key is released; `attestation_failed` is journalled; the task goes back to the requester to choose another verified worker, run locally, or cancel. The failing device isn't offered for Tier 2 until it attests again |
| The environment crashes or the device leaves mid-run | W2's ordinary failure rules; a retry is a new attempt with a new attestation and key |
| A receipt reports a lower tier, or no attestation digest | The result is refused and discarded unread; the task is marked failed |
| A vendor vulnerability is published | Accepted TCB levels move up (in the authority's policy, and in the app's defaults); devices below them stop qualifying |

## Tier 3: cryptographic computation (research)

The material from the first version of C0, now a research track:

- **FHE:** the requester encrypts, the worker evaluates an approved
  computation on ciphertext, the requester decrypts. Computations must be
  written in a scheme's operations (CKKS for approximate vectors, BFV/BGV
  for exact integers, TFHE for boolean and lookup functions), so only a
  short catalogue of built-in workloads, never uploaded programs.
- **MPC:** shares to at least three **independent trust domains** (three
  devices of one person are one domain; Relay knows who a device belongs
  to), collusion threshold stated per task, malicious-secure where the
  cost allows.
- **Libraries, honestly:** OpenFHE (C++, BSD-2; Rust binding or a separate
  worker process; iOS cross-compiling unknown); tfhe-rs (Rust, TFHE only;
  commercial use needs a patent licence from Zama); Apple's
  swift-homomorphic-encryption (BFV, Apache-2.0; ciphertexts not
  compatible with OpenFHE); MP-SPDZ (research software, its own sockets to
  be carried over iroh). Prototypes stay out of the Relay app, in a spike
  beside `examples/relay/spike`.
- **Questions to measure on Reuben's machines:** time for an encrypted
  sum, a 1,024-value dot product and cosine similarity against 1,000
  vectors; ciphertext and evaluation-key sizes; memory at 128-bit
  security; whether the iPhone can encrypt and decrypt practically.
- **A limit to state plainly:** encrypted inference of a 4B to 8B language
  model on ordinary laptops isn't practical. First experiments are small:
  encrypted similarity search over your own embeddings, scoring, small
  classifiers.

## Acceptance tests

Each must pass before the tier it covers is offered; the Tier 2 ones
before C1 ends.

| Test | Expected |
|---|---|
| A Tier 2 task, only Tier 1 workers available | Not submitted; offered wait, local, or cancel; never a Tier 1 run |
| A worker alters the task's tier in its stored record | Signature check fails; the task is refused |
| A worker returns a receipt saying Tier 1 for a Tier 2 task | The result is discarded unread; the task fails |
| A device claims Tier 2 with no attestation, a replayed one, or another task's nonce | No key released |
| An attestation with a revoked TCB level or an unknown measurement | No key released; `attestation_failed` journalled |
| A Tier 2 run, then the host's disk, logs, journal and crash folder searched for the input's bytes and the data key | Neither found |
| A Tier 2 task on a host whose GPU isn't in confidential mode | Runs CPU-only or not at all; never on the plain GPU |
| A retry after a crash | New attestation, new key; the old key is never accepted |
| The pool authority's policy lists a bad measurement | The requester still refuses it if it isn't in the requester's own accepted list |
| Both approval screens | Show the tier and what the contributor can and can't see |
| Tier 1 task's temp files and logs | Inherit Tier 1 (W2's per-task folder, removed with the task) |

## Roadmap

C0 to C3 are a separate track. P1 to P5 build Tiers 0 and 1 and wait on
nothing here.

| Stage | Work | Exit |
|---|---|---|
| **C0** | This specification: tiers, threat model, protocol, attestation, key release, failure handling, tests | Agreed by Reuben; documentation only |
| C1 | Confidential CPU execution: one built-in workload in an attested TDX or SEV-SNP environment, the attestation and key-release flow, the tests above | Passes on real confidential hardware. None of Reuben's machines has a TEE today, so C1 needs a confidential VM or a server with one; which is his call |
| C2 | Confidential GPU inference: investigation of GPUs with a confidential mode and attesting them with the CPU environment | A written finding. The GTX 1060 has no confidential mode; this means data-centre GPUs |
| C3 | Cryptographic computation research (Tier 3): the FHE and MPC questions above | Written findings and numbers |

## Not building

A marketplace or payments; encrypted shells or virtual machines that run
arbitrary code; uploaded programs at any tier; distributed GPU memory;
splitting a language model across other people's machines; our own
cryptography; trusting a pool authority's word instead of verifying
attestation; any "private" label that doesn't name its tier.

## Open questions

- C1's hardware: a cloud confidential VM, a rented server, or a machine of
  Reuben's own with TDX or SEV-SNP.
- Offline checking of vendor certificate chains and revocation on iPhone
  and Linux.
- GPU attestation without telling the vendor each check (before C2).
- Whether a Tier 2 donor needs its own `tier2` donate grant from the pool
  authority, beyond its offer, when P5 admits outside contributors.
