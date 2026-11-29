# Contribute computing power, not access

Status: **deferred** (Reuben, 2026-11-29 16:12: the first milestone is
one computer donating about 5% of its CPU to another for one ordinary
task; this is where it may go after that). Research direction,
documentation only. Reuben, 2026-11-29 15:58.
It extends the [privacy tiers (C0)](relay-confidential-compute.md) and
is kept apart from the compute pool's P1 to P5 (W0.5,
`relay-workshop-pool.md` in PR #513), which it doesn't hold up or
change. Nothing here is built.

The product promise:

> **Contribute computing power, not access.** People can help an AI grow
> more capable without becoming operators of that AI, seeing its private
> information, or giving up control of their own devices. Someone with
> an old laptop can still contribute a little, safely.

## The contribution model

A contributor receives a **bounded task**, never a whole conversation or
an open model session.

- The **owner** keeps the model's identity, the full prompts, memory,
  keys and the final output.
- The **coordinator** (the owner's own device that runs the job) breaks
  work into small operations.
- **Contributors** receive encrypted data, cryptographic shares, or
  deliberately limited public-data tasks, according to the task's tier.
- **Results** go back to the coordinator, which verifies and reconstructs
  them.
- **No contributor** gets enough to reconstruct the complete model or a
  private interaction, alone or together with others up to a stated
  threshold.

**Splitting is not automatically secure.** Cutting a prompt into pieces
or a model into layers can still expose weights, inputs or intermediate
activations, especially when contributors combine what they hold. Every
proposed split has to be shown to protect them before it is used; that
is the research programme below, not an assumption.

## Three kinds of work

| Kind | What | Tier ([C0](relay-confidential-compute.md)) | Where it runs |
|---|---|---|---|
| **A. Public computation** | Public datasets, indexing, non-sensitive preprocessing, anything needing no private information | Tier 1 | Any contributor within its limits |
| **B. Fragmented private computation** | Cryptographic shares or encrypted operations; no contributor receives the complete context | Tier 3 (and Tier 2 where attested hardware exists) | Contributors that meet the tier and have the capacity |
| **C. Owner-only computation** | Decryption, private memory, sensitive tool use, final output | Tier 0 | Only the owner's own devices |

Choosing who gets a task looks at **both** its privacy requirement and a
contributor's capacity. A low-usage contributor may get small public
tasks or suitable cryptographic fragments, but **never weaker privacy
because its machine is less powerful** (C0's rule: no silent downgrade).

## Low-usage contribution (a first-class feature)

Someone should be able to help with a small, predictable amount of spare
capacity without turning their computer into an AI server.

### Profiles

| Profile | CPU allowance | Intended for |
|---|---|---|
| Minimal | 1 to 5% | Tiny background tasks |
| Light | 5 to 10% | Occasional useful computation |
| Balanced | 10 to 25% | Regular contribution |
| Full | Set by the contributor | Larger workloads when idle |

**What a percentage means:** a share of the device's **aggregate logical
CPU capacity** (all logical cores together), and the cap covers **all
Workshop tasks combined**, never per task. Minimal at 5% on an 8-thread
machine is 0.4 of one logical core in total (`cpu.max` of 40000 per
100000 µs across the Workshop cgroup).

These are proposed defaults, **not guaranteed CPU limits on every
operating system**. Where a platform can't enforce a limit, the app says
so rather than pretending it can.

### Controls every profile has

| Control | Behaviour |
|---|---|
| Idle only | Work only while the computer is otherwise idle |
| Battery | Pause on battery power, or below a chosen level |
| Temperature | Pause or slow down when the device runs hot |
| Memory cap | A RAM limit, set separately from CPU |
| Network cap | A bandwidth limit; no large downloads |
| Immediate pause | Stop accepting new tasks at any time (W0.5's Stop now / Finish current still apply to the running one) |
| Transparency | CPU time, RAM, bandwidth and contribution history shown on the device |
| No hidden escalation | The coordinator can't exceed the contributor's limits; the contributor's device enforces them, whatever a task asks for |

### More than a CPU percentage

Three different things, never confused:

| | What it is | What it decides |
|---|---|---|
| **Estimated cost** | The task's declared CPU seconds, peak RAM and bytes | Whether a task is offered to this device at all. Only a guess |
| **Enforced limits** | Hard OS limits on CPU share, memory and bandwidth for all Workshop work | What the task can actually use, whatever it asks for |
| **Wall-clock limit** | The longest the device lets one task occupy it | When a task is stopped, even if it stays within its other limits |

An estimate can't guarantee a task finishes within its budget; only the
enforced limits and the wall-clock limit protect the contributor.

A percentage alone isn't enough. A low-usage contributor must not be
given a task that holds its machine for hours at 5%. So:

- Each task carries an **estimated cost** (CPU seconds, peak RAM, bytes
  in and out), and the contributor's device refuses a task whose estimate
  doesn't fit its profile, **before** fetching any input.
- A **wall-clock cap per task** follows from the profile (for example,
  Minimal takes only tasks that finish within minutes at its allowance).
- The device measures what was **actually consumed** and stops a task that
  exceeds its estimate by more than a margin; overruns are reported, and a
  workload that keeps overrunning stops being offered to low profiles.
- Limits are enforced locally: cgroups v2 on Linux (`cpu.max`,
  `memory.max`) where available, the same mechanism W0.5 prefers for
  donations; on other systems, the honest equivalent or a stated
  limitation.

How this joins W0.5: a profile becomes the resource part of a donor's
offer (W0.5's offer already has CPU, memory and time limits). That
change waits until P1 to P4 have passed, and needs Reuben's decision; P1
to P5 go ahead without it.

## The contributor app (Reuben, 2026-11-29 15:59)

Contributing should feel like installing an ordinary lightweight app,
not joining a distributed-computing research project: **install, choose
how much to contribute, leave it running.** The technical complexity is
hidden; the controls and privacy guarantees stay visible.

### Joining in under a minute

1. **Download** a clearly labelled installer (Linux first; Windows and
   macOS after), ideally also runnable as a portable app.
2. **Join a network** by scanning a QR code or typing a short invitation
   code from the person running the network. It uses the contributor's
   Relay identity (made on first run, or an existing one), never a new
   account. This is the pool's one-time 15-minute word code bound to the
   device's key (W0.5, P1 part 2), not a second joining system.
3. **Choose limits:** Minimal (the default and the recommendation),
   Light, Balanced or Custom. The app detects the hardware and suggests a
   safe start.
4. **Review privacy:** what the device will receive, what the network's
   owner can see, what the contributor can't see, and the privacy label
   of the work it may get.
5. **Start contributing:** a small background service does the
   scheduling; a tray icon gives pause, resume, status and settings.

The opening screen's words, as Reuben drafted them: "Help power private
AI. Share a little spare computing power. Stay in control of your
device. Your device. Your limits. Your choice." Defaults on that screen:
Minimal selected, **Only work when idle** on, **Pause on battery** on.

### Ordinary devices

No gaming GPU or specialist hardware needed.

| Device | Contribution |
|---|---|
| Old laptop | Minimal CPU tasks |
| Everyday desktop | Light or Balanced CPU tasks |
| Modern workstation | CPU, and optional GPU tasks |
| Small home server | Continuous, within the contributor's limits |
| Raspberry Pi | Very small compatible tasks |

The app detects CPU architecture, RAM, GPU, operating system and thermal
limits, and runs a **compatibility test** before it accepts any work. A
device that can't safely run a task never receives it. Phones come
later: their background-execution rules are much stricter.

### The dashboard

Shows: whether it is active, CPU use, RAM used, contribution time, tasks
completed; controls for accepting new tasks, **Pause immediately**, and
changing limits. It shows resource use and task outcomes, **never task
contents**.

The CPU target is enforced by the operating system's scheduling and
resource controls, not just displayed; memory limits are hard, heat
stops or slows work, and there is a kill switch (the low-usage controls
above).

### Privacy labels

Contributors see a plain label, not FHE, MPC or secret sharing. Each
label is one of C0's tiers, so it stands for a **verified technical
property**, never a marketing promise:

| Label | Means | Tier |
|---|---|---|
| Public | The task holds no private information | 1 |
| Protected | Encrypted or cryptographically divided computation | 3 |
| Hardware protected | Runs in an attested confidential environment | 2 |
| Owner only | Never leaves the owner's trusted devices (so a contributor never sees this label on a task) | 0 |

The system refuses to send a task to a contributor whose device or
method can't meet the task's label (C0's no-downgrade rule).

### Milestones: CA1 to CA6

Reuben named these C1 to C6. Those numbers are already C0's
confidential-compute stages, so the contributor app's milestones are
**CA1 to CA6** (contributor app) here.

| Stage | Deliverable | Builds on |
|---|---|---|
| CA1 | Contributor agent (a separate, lightweight part of Relay Workshop) and device detection; Linux first | Relay's Rust core and CLI |
| CA2 | Resource limits, idle detection, pause and resume | Build-order step 2 (the low-usage scheduler prototype) |
| CA3 | Invitation, joining and revocation | The pool's P1 (records, revocation) and its joining code; not a second system |
| CA4 | Dashboard and task accounting | The pool's accounting (P4: offered, reserved, consumed, delivered; Reported, Acknowledged, Validated) |
| CA5 | Privacy-tier enforcement and compatible task scheduling | C0's tiers; only Public (Tier 1) until a higher tier is demonstrated |
| CA6 | Automatic updates, diagnostics, reliable recovery | W2's journal for recovery |

None of these starts before Reuben's go; P1 to P5 carry on as agreed and
supply CA3 and CA4's foundations.

## Research programme

Separate from the Workshop implementation, so it holds up nothing.

| Area | What it must establish |
|---|---|
| Task fragmentation | How to divide inference without exposing the whole model |
| FHE | Whether encrypted computation is practical for small neural networks |
| MPC and secret sharing | Whether several contributors can compute without seeing each other's shares, and at what collusion threshold |
| Model confidentiality | How to prevent weight and architecture extraction |
| Prompt confidentiality | How to protect inputs, activations and intermediate state |
| Verification | How to detect incorrect or malicious computation |
| Low-resource scheduling | How to spread work across CPU-limited contributors |
| Quantisation | Whether ternary and low-bit models cut cryptographic overhead |
| Privacy leakage | What task sizes, timing and network metadata reveal |

## Build order

Each step starts only when the one before has an answer, and the
cryptographic steps start only on Reuben's go.

| Step | Work | Exit |
|---|---|---|
| 1 | Research and threat model: exactly what a contributor can and can't learn, per kind of work and per split | A written threat model, reviewed by Reuben |
| 2 | Low-usage scheduler prototype: CPU, RAM, temperature, battery and network limits with harmless test workloads (hashing, sorting, synthetic matrix work), outside the Relay app | A contributor at Minimal stays within its limits on Reuben's Linux machines, measured, and pauses on idle-end, battery and heat |
| 3 | Cryptographic experiments: OpenFHE and MP-SPDZ on small matrix operations | Times, sizes and memory on Reuben's machines |
| 4 | A tiny neural network, fragmented or encrypted, end to end | Correct output; what each contributor held, documented |
| 5 | A small language model: a tiny transformer, then progressively more complex inference | The same, with the leakage measured |
| 6 | Relay integration | Only once the privacy properties above are demonstrated |

## Open questions

- Who the coordinator is when the owner's only device is an iPhone (C0
  already asks whether the owner's role moves to one of the person's
  computers).
- How a contributor's estimate is trusted when the workload is new:
  measure on the owner's own devices first.
- Phones: not until desktop contribution works (Reuben: background
  execution on phones is much more restrictive).
- Windows and macOS installers, tray icons and service management are
  new ground for a Linux-first project: which packaging, and who tests
  on those systems.
- Whether a contributor who already uses Relay sees Workshop inside
  Relay, or a separate small app sharing Relay's identity.
