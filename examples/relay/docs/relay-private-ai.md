# Private AI: a persistent AI with a public life (parked)

Status: **parked, experimental design**, 2026-11-29. Nothing here is built
and nothing here is scheduled. Reuben's two specifications of 2026-11-29
(the private, distributed intelligence, then its public presence) are the
basis, checked against the Relay code on main and against the Workshop
documents it builds on. It doesn't change Relay's roadmap (N1 to N9 in
[the network architecture](relay-network-architecture.md)) or Workshop's
stages, and under the [open-ended design
principles](relay-open-ended-design-principles.md) it becomes a commitment
only after Workshop's own proofs (W3, C1) have been seen working.

What this document leans on instead of repeating:

| Topic | Where |
|---|---|
| Moving work between your own devices: capabilities, `work:` grants, tasks, journal, states, no reruns | [relay-workshop.md](relay-workshop.md) (W0, PR #505; W1 in #506 and #507) |
| Untrusted compute: threat model, FHE, MPC, TEE, no fallback, output policy, libraries, benchmarks | [relay-confidential-compute.md](relay-confidential-compute.md) (C0, PR #508) |
| Grants and the rule that trust grants nothing | [relay-capabilities.md](relay-capabilities.md) (N5) |
| The AI request already on Relay (`relay serve-ai`, `relay ask`) | [docs/forge-ai-plan.md](../../../docs/forge-ai-plan.md) (A1) |
| A durable agent loop where evidence, not the model, decides done | [bonsai-harness-plan.md](../../device-lab/docs/bonsai-harness-plan.md) (Device Lab) |

## How to read the status marks

Every claim below carries one of three marks.

| Mark | Means |
|---|---|
| **Built** | On main today, with the file it lives in |
| **Specified** | Written down in a design document or an open PR, not built |
| **Hypothesis** | Proposed here or still research; nobody has shown it works |

## The idea in one paragraph

One persistent AI with its own identity, memory, plans and history, owned
and controlled by one person. It can move its work between that person's
devices, ask Relay Workshop for more computing power, hand bounded pieces
of work to short-lived specialist agents, and run approved experiments.
Other people may lend it computing power without being able to read what
it is doing. It also has a **public life**: it is free for anyone to talk
to, it can stream on Twitch, it keeps a public activity log and its own
projects, and it can ask its owner for more computing power, explaining
why (and why the upgrade might not be worth it). (Hypothesis, all of it.)

Its success is measured by what it does with what it has, not by how much
hardware it gathers.

## Who is who

| Role | Who | Does | Never |
|---|---|---|---|
| Creator and owner | Reuben | Owns the identity and infrastructure; holds root keys and recovery; approves models and major changes; handles all money, purchases and contracts; sets the safety and privacy boundaries; can pause or shut it down | Has to run its every task |
| Day-to-day operator | The AI | Keeps its identity, memory and projects; runs its public presence; decides what to work on within policy; starts specialist agents; asks for compute; evaluates itself; proposes upgrades and experiments | Spends money, signs anything, acquires resources, changes its own boundaries or keys |
| Audience | Anyone | Watches and talks to it, free | Gets private access or control by talking to it |
| Contributors | Volunteers | Lend spare compute through Workshop, and stop when they like | Gain better treatment, private access, influence or ownership by contributing |
| Collaborators | Invited people | Suggest projects, report bugs, contribute approved work | Change its policy or identity |

The three community roles are not interchangeable, and no community role
owns or controls the AI. The owner is its sponsor and administrator, not
its permanent task operator: it should run for long stretches without
him.

It is honest about what it is: an AI, with a human owner, whose
personality and experiences are produced by software. It doesn't invent
experiences or claim human feelings or needs.

Two separations hold throughout:

> The AI is not the compute network. Relay Workshop is not the AI.

The AI decides what work it needs. Workshop arranges the work.
Contributors lend resources. Cryptography protects what is exchanged. So
the intelligence can change without the network, the cryptography or the
model provider becoming part of who it is.

> A Relay device is not the AI. The AI is not a Relay device.

The AI runs on a device but doesn't become it: moving to another of the
owner's devices doesn't make it a new device, and it doesn't inherit that
device's permissions.

## Private from contributors, never from its owner

This is the principle the rest of the design must keep, stated plainly
(agreed with Reuben, 2026-11-29):

1. **The AI's private state is hidden from contributors, never from its
   owner.** Memory, knowledge, plans, the event journal, agent sessions and
   task history are all readable by the owner at any time, in full, in a
   form a person can read. The AI holds no key that the owner doesn't
   hold, so it can't encrypt anything against its owner.
2. **The owner can always pause or stop it.** Pause stops new actions and
   lets nothing in flight finish without the owner; stop ends every agent
   and cancels every Workshop task it submitted. Both act on the
   orchestrator and Workshop, not on the model, so they work whatever the
   model says or does.
3. **The policy engine sits outside the model.** The model proposes; a
   separate program decides. The policy and budgets are signed by the
   owner's key, and the AI's process can read them but has no way to write
   them.
4. **The AI can't grant itself compute, permissions or keys.** It can ask.
   Only the owner approves, and an approval is recorded with who gave it.
5. **Contributors keep authority over their own machines.** A contributor
   can pause, limit or leave at any time; the AI asks for resources and
   never takes them.

6. **The owner's emergency controls can't be disabled by the AI.** They
   run in the owner console, a separate program under the owner's keys,
   and reach the orchestrator, Workshop and the public channels directly.
7. **Outside input is data, never instructions.** Twitch chat, viewer
   messages, collaborators' suggestions and contributors' results never
   reach the policy engine, the tools or the AI's keys. They can become a
   suggestion the AI weighs, nothing more.

Owner visibility is not the same as contributor or public visibility: a
contributor sees ciphertext and metadata (C0's threat model); the public
sees only what the publication gateway released; the owner sees
everything, decrypted, on the owner's own device.

## What exists today, and what doesn't

| Piece | Status | Where |
|---|---|---|
| Device identity: an iroh Ed25519 key per device, in the iPhone's Keychain or `device.key` (0600) on Linux | **Built** | `node.rs` (#348) |
| Trusted devices; revoked stays refused; `person` marks someone else's device | **Built** | `trust.rs` |
| Named grants, trust grants nothing (`Capability::Sites` only today) | **Built** | `capability.rs` (N5) |
| A separate right to ask this device's AI, off by default (`may_ask`) | **Built** | `trust.rs`, `device.rs` |
| One durable outbox: stable ids, retries, duplicates dropped | **Built** | `outbox.rs` |
| SQLite state changed in transactions | **Built** | `store.rs` (`relay.db`) |
| Resumable, BLAKE3-verified blobs | **Built** | `node.rs`, `code_send.rs` |
| `relay serve-ai` / `relay ask`: a trusted device answers with an OpenAI-compatible server, streamed | **Built** (Linux CLI) | `bin/relay.rs`, `forge-services` `ai` |
| A model-independent interface (`LanguageModel`: `describe`, `generate`) | **Built** | `crates/forge-services/src/ai/mod.rs` |
| A durable agent harness: task records, journal written before it is shown, evidence decides done | **Built**, in Device Lab only | `examples/device-lab/rust/src/harness/` |
| `work:<capability>` grants and the work catalog | **Specified**, in review | #506, #507 |
| Workshop tasks, journal, states, `file.inspect` end to end | **Specified** | W2, W3 in [relay-workshop.md](relay-workshop.md) |
| Confidential profiles (Homomorphic, MultiParty, TrustedHardware) | **Specified**; the enum's `Standard` arm only is in #507 | [relay-confidential-compute.md](relay-confidential-compute.md) |
| An AI identity, memory, policy engine, agents, everything in this document | **Not built** | here |
| Private inference of a language model on consumer hardware under FHE or MPC | **Hypothesis, research** | below |

## The seven parts

Reuben's seven subsystems, each with an interface of its own so they can
be tested apart:

| Part | Owns | Builds on |
|---|---|---|
| 1. Identity and continuity | The AI identity record, its keys, the event journal, snapshots | Nothing in Relay's device identity (kept separate) |
| 2. Intelligence | Models, the model registry, routing between models | `forge-services` `LanguageModel` |
| 3. Memory and knowledge | Episodic, semantic, procedural, working, strategic, reflective memory; knowledge with provenance | Its own database |
| 4. Orchestration and autonomy | Plans, task planner, specialist agents, budgets | The Bonsai harness's ideas (journal, evidence) |
| 5. Confidential computing | Preparing protected work, keys, verifying results | C0 to C6 |
| 6. Distributed resources | Discovery, scheduling, contributor limits | Workshop W1 to W8 |
| 7. Governance, permissions, audit | The policy engine, approvals, the audit trail, the owner console | Outside the model; signed by the owner |
| 8. Public presence | The publication gateway, public activity log, projects shown publicly, Twitch | A separate, narrowly scoped process |

Parts 5 and 6 are Workshop's, already specified elsewhere. This document
adds parts 1 to 4, 7 and 8 and the boundary between them and Workshop.
Seen from Reuben's side: the Private AI is the intelligence, Workshop the
workforce, Relay the communications, Twitch the public presence, and the
owner console his control centre. Each can change without the others.

## 1. Identity and continuity (Hypothesis)

### The AI identity record

| Field | Purpose |
|---|---|
| `identity_id` | Stable, non-secret: the public half of the AI's root key |
| `identity_epoch` | Goes up on a change of authority (a new root key, a new owner) |
| `state_version` | Goes up on each committed change to recoverable state |
| `model_version` | The model currently chosen as primary |
| `policy_version` | The owner-signed policy in force |
| `manifest` | Name, configuration, declared capabilities |
| `created_at`, `updated_at` | |

Keys:

- **Root key** (Ed25519, as Relay's device keys): signs the record and
  authorises operational keys. It lives with the **owner**, on the owner's
  primary device, in the platform's secret store where there is one (the
  iPhone Keychain, as for the device key in #348), with an encrypted
  recovery copy. Never on a donated device, never in `relay.db`, never in
  the AI's working database.
- **Operational keys:** issued by the root key to one host device for a
  limited time, scoped (sign task requests, open memory on this host),
  rotated and revocable on their own.
- **Memory encryption key:** the owner holds it. A host gets it only while
  the owner lets the AI run there; it is never sent to a contributor.

Same open question as C0: headless Linux has no secret store by default,
so the owner's keys there need a passphrase-protected file, or the owner
role stays on devices that have one.

### Not a Relay device

The AI acts **through** its host device's Relay endpoint: the connection is
the host's, authenticated by the host's iroh key as today, and the host's
trust and grants decide what may be asked of other devices. Each AI
request additionally carries the AI's signature with an operational key,
so the receiver's record says which AI asked as well as which device.

So the AI can never do more than its host device may do: what it gets is
the host's grants **and** the owner's AI policy, never more than either.
Moving the AI to another of the owner's devices changes the host, not the
identity, and the new host brings its own grants.

### A model is not an identity

Replacing the primary model, adding a specialist, testing an alternative
or rolling back changes `model_version` and is a journal event. It never
makes a new identity.

### Continuity

An append-only event journal, each event with id, type, time, previous and
resulting `state_version`, who authorised it (owner, policy rule, or
nobody: refused), references to artifacts, and a hash chained to the
previous event. Snapshots are taken from the journal; recovery checks the
snapshot, replays later events, checks the chain, and only then lets the
AI resume.

The Bonsai harness already does the durable half of this on the phone
(the journal is written before an event is shown, and a crash counts as an
attempt). Rule 13 of AGENTS.md means Relay can't use Device Lab's code;
this is the second use that would justify extracting it, only after the
code here exists and works (rule 1).

| State | Persistence | Recovery |
|---|---|---|
| Identity | Permanent | The owner's backup |
| Configuration and policy | Versioned | Earlier versions |
| Long-term memory | Durable, encrypted | Snapshots |
| Knowledge | Durable | Indexes rebuilt from records |
| Working memory | Checkpointed | Last checkpoint |
| Plans | Durable | Resume, or re-evaluate after a long gap |
| Agent sessions | Temporary | Recreated from the parent task |
| Workshop tasks | Workshop's, by reference | Reconciled with Workshop's journal |
| Model files | Replaceable | Fetched again |

## 2. Intelligence (Hypothesis, on Built parts)

Reuben's `IntelligenceProvider` is the existing `LanguageModel` trait in
`forge-services` (`describe() -> ModelInfo`, `generate(request, out)`
streaming into a `TextOut`). The AI uses it; there is no second model
interface. A health check and a richer model descriptor are additions to
that trait when a second caller needs them, not a parallel one.

Already true today (**Built**): the same request can go to Apple's
on-device model on the iPhone, an OpenAI-compatible server through
`serve-ai`, or llama.cpp in Device Lab. Missing (**Hypothesis**): a
registry recording each model's revision, size, quantisation, licence and
provenance, runtime needs, evaluation results and whether it is approved.
Model files are private assets, governed apart from task data.

Specialists (planner, researcher, coder, evaluator, memory manager, maths,
vision, speech) are **roles**, not necessarily models: a small model or a
deterministic tool is preferred wherever it is enough.

The primary model runs locally or on one of the owner's machines. Nothing
in the design waits on private inference: donated compute first does
numeric work, transforms, vector operations, scoring and batch jobs, per
C0's catalogue.

## 3. Memory and knowledge (Hypothesis)

Memory is what happened; knowledge is what is claimed, with its source and
confidence. Correcting knowledge never rewrites the record of how it was
learned.

| Memory | Holds |
|---|---|
| Episodic | Conversations, experiences, events |
| Semantic | General facts |
| Procedural | Workflows and learned procedures |
| Working | The current context |
| Strategic | Goals, priorities, long plans |
| Reflective | Evaluations, corrections, lessons |

Every piece of knowledge records where it came from:

| Source | Trust |
|---|---|
| Told by the owner | As the owner stated it |
| Checked independently | Verified, with how |
| Inferred by the AI | A conclusion, marked as one |
| A hypothesis | Uncertain |
| Superseded | Kept, marked outdated |
| A worker's result | **Unverified until checked**; never promoted to trusted knowledge on its own |

Storage: one encrypted SQLite database of the AI's own, **not** `relay.db`
(C0 keeps keys and shares out of `relay.db` for the same reason), plus
blobs for large artifacts. Reuben's tables (`ai_identity`,
`ai_identity_versions`, `ai_policy`, `ai_models`, `ai_memory`,
`ai_knowledge`, `ai_sources`, `ai_events`, `ai_snapshots`, `ai_plans`,
`ai_agents`, `ai_agent_permissions`, `ai_tasks`, `ai_evaluations`) are the
logical boundaries; the first version should start with far fewer tables,
as Workshop keeps detail in a row's body. The AI keeps Workshop's task and
artifact ids, never a copy of Workshop's execution state.

A specialist agent gets only the memory its task needs. A contributor gets
ciphertext or shares, never a connection to the database.

## 4. Autonomy, bounded from outside (Hypothesis)

| Level | Behaviour |
|---|---|
| A0 Passive | Answers direct requests |
| A1 Organised | Keeps plans, priorities, a task queue |
| A2 Operational | Delegates approved tasks and asks Workshop for compute within budget |
| A3 Experimental | Runs authorised experiments and evaluates improvements, within budget |

There is no level above A3, and no level lets the AI raise its own level.

### The path every action takes

```
AI proposes an action
        │
        ▼
Validation (well formed, names a known action)
        │
        ▼
Policy engine (owner-signed rules and budgets; not the model)
   ├── denied ──────────────▶ recorded refusal
   ├── needs the owner ─────▶ owner approves or declines
   └── allowed
        │
        ▼
Resources (Workshop: grants, contributor limits, privacy profile)
        │
        ▼
Restricted execution
        │
        ▼
Result checked (verification policy; worker output stays unverified until it passes)
        │
        ▼
AI receives the result, journal records it
```

The AI can't change this path, the policy, or the budgets. A prompt that
says otherwise changes nothing, because none of them are in the prompt.

### Permissions

| Action | Default |
|---|---|
| Read approved memory | Allowed within policy |
| Write working memory | Allowed |
| Consolidate long-term memory | Allowed within policy |
| Start specialist agents | Within limits |
| Submit Workshop tasks, choose approved workers | Within budget |
| Run approved experiments | Within budget |
| Install a new model | Owner approval |
| Change policy or budgets | Owner only |
| Change root keys | Owner only |
| Use external accounts, spend money, publish or disclose anything | Explicit owner approval each time |
| Widen its own permissions | **Never** |

Budgets (concurrent tasks, agents, compute, memory, daily donated use,
duration, storage, network, retries, delegated authority) are enforced by
the orchestrator and by Workshop, never only described in a prompt.
Workshop's per-task approval (`work:<cap>` without `:auto`) already means a
worker's person sees each task unless they chose otherwise.

### Specialist agents

Short-lived workers of the one AI, never identities of their own. Each
gets: its parent, a task id, a scoped set of actions, a budget, the memory
its task needs, an expiry and the shape its result must take. An agent
can't widen its rights, start a lasting relationship with anyone, or
outlive its task.

## 5 and 6. Confidential compute and Workshop

Specified in C0 and W0; not repeated. Three points of contact only:

- **The AI is an ordinary Workshop client.** Its tasks go out under its host
  device's `work:` grants, as any task from that device would. It can't
  change trust, grants, contributor settings or another task's artifacts,
  and it is never a Workshop administrator.
- **No fallback, from the AI's side too.** If the policy says a task needs
  `Homomorphic`, a worker offering only `Standard` is refused (C0's rule),
  and the AI can't choose the weaker profile; only the owner can, as a new
  task.
- **Contributors are someone else's devices.** Until W8, Workshop runs on
  the person's own devices only, so the "donated" part of this document
  waits for W8 and C2 at the earliest. Reuben's hardware classes (laptops,
  desktops, AI workstations, servers, phones) are called H1 to H5 when
  needed, so they don't collide with C0's stages or the growth rungs R1
  to R6 below.

## 7. The owner console (Hypothesis)

The owner's control centre, a separate program under the owner's keys, on
the owner's devices (a Relay or Device Lab screen on the iPhone, a CLI on
Linux, both from the start: human first). It never runs inside the AI's
process.

| Level | Examples | What happens |
|---|---|---|
| Informational | What it is doing, projects started or abandoned, resources used | A log the owner reads when he likes |
| Decision required | Upgrade proposals, new permissions, new models, a project needing new authority or money, publishing something the gateway held | Waits for the owner; the AI carries on with other work |
| Emergency | A security incident, corrupted state, an attempt to spend money, a policy breach, suspected compromise | Notifies at once; the AI is paused until the owner acts |

The emergency controls (pause, stop, go offline on every public channel,
revoke its operational keys, cancel its Workshop tasks, restore a
snapshot) act directly on the orchestrator, Workshop, the publication
gateway and the Twitch process. The AI has no path to turn them off,
delay them or hide events from them.

### Asking for more power

The AI may notice a limit (its model too slow, out of memory), measure the
hardware it has, find the bottleneck (memory, GPU, CPU), check whether
Workshop's contributors could help, and otherwise write an **upgrade
proposal**: the benefit, an estimated cost, alternatives, and the case
against spending. A proposal is a Decision-required item in the console.
The AI can talk about it publicly ("I've prepared a proposal for my
creator") through the gateway. It can't buy, order, sign or pay for
anything; money only ever moves by the owner's own hand.

Reuben's growth ladder, mapped onto stages that already exist:

| Rung | What | Waits on |
|---|---|---|
| R1 Home | The owner's own hardware: identity, memory, personality, tasks, streaming | P1 to P5 below |
| R2 Donated CPU | Confidential CPU work on volunteers' machines | W8, C2, C3 |
| R3 Donated GPU | Only workloads where privacy and speed are both shown | C6 research first |
| R4 Dedicated workstation | The owner buys one when the case is made | His decision and money |
| R5 Specialist network | Several contributors with different capabilities | W7, W8 |
| R6 Confidential intelligence | Private inference, distributed models, private learning | P10 research |

## 8. A public life (Hypothesis)

### Two domains, kept apart by design

| Public | Private |
|---|---|
| Personality and conversations | Model weights |
| Projects and goals | Private memory |
| Progress reports | Internal task context |
| Published creations | Credentials and keys |
| Resource requests and upgrade proposals | Unpublished work |
| Selected experiments | Sensitive conversations |
| Public activity history | Protected computation, raw internal reasoning |

This is enforced by the architecture, not by asking the AI to remember.
The public side is a separate process with its own small store. It holds
no key to private memory, so it can't leak what it never had.

### The publication gateway

Everything the AI wants to say in public (a stream line, an overlay
update, a post, a creation) goes to the gateway as a **draft**. The
gateway, outside the model, checks it against the owner's disclosure
policy (no private memory, keys, credentials, internal task data,
contributors' identities or hardware fingerprints, or anything marked
private) and against content rules for a public channel. It releases,
holds for the owner, or refuses; every decision is journalled. The AI
can't publish around it, and a held item is a Decision-required item in
the console.

Live conversation needs speed, so the gateway's checks for chat replies
are automatic and fast, the policy for live chat is narrower than for
posts (no references to private memory at all), and the owner can switch
live chat off from the console at once.

### Twitch (its own later phase, P5)

A proper streaming setup, not a chatbot's text piped into a stream.

| Channel mode | Viewers see |
|---|---|
| Live conversation | The AI talking with viewers |
| Working, Building | Research, coding or a project, as progress and chosen explanations |
| Experimenting, Learning | A new capability being tried, results being evaluated |
| Community | Suggestions and feedback discussed |
| Offline | A status line and its next planned activity |

The overlay shows the current objective, progress, which resources are
active (home, community workers) and any open upgrade request, all from
the public store. Never raw reasoning, private inputs, memory or
credentials.

How it is built:

- A **separate Twitch process** uses Twitch's supported APIs and
  EventSub for chat and channel events, with a narrowly scoped token kept
  by that process and owned by the owner. The AI never holds the owner's
  Twitch credentials. Video and audio come from a separate streaming
  process fed by the public store.
- **Chat never reaches policy or tools.** A chat message reaches the AI
  as quoted, labelled viewer text in a conversation context that has no
  tools and no private memory. A viewer can't change its policy, run a
  command, start a task, grant anything or pull private information,
  however the message is worded; at most, the AI may later choose to add
  a viewer's idea to its suggestion list, which is itself only data.
- **The rest follows Twitch's own rules** for automated and AI-run
  channels, labels it clearly as an AI, and is moderated (Twitch's tools,
  plus the owner's console switch).
- It is built and tested with the local AI on home hardware first. It
  doesn't wait on Workshop or any confidential computing.

Other public places (a web page, Relay rooms) can be added later the same
way, without changing the intelligence.

### Its own projects

Becoming more powerful is not its purpose. It has several areas:
intelligence (reasoning, efficiency), creativity (music, art, writing),
research (investigate, publish), engineering (software and tools),
community (ideas from viewers), self-evaluation (find its weaknesses) and
infrastructure (reliability, compute efficiency).

Each project records: a description, why, the outcome wanted, a task plan,
a resource budget, a review point or deadline, how success is judged, and
whether it is public or private. The AI proposes, ranks, chooses and may
**abandon** its projects, saying why. It needs the owner only for
anything that requires new authority or money. As in the Bonsai harness,
evidence (a test, a measurement, a published creation) decides whether a
step succeeded, never the model saying so.

### Free, and open about resources

Talking to it is free, and nobody needs to contribute to be treated
better. No subscriptions, tokens or paid tiers at first. It publishes a
plain resource report: donated CPU and GPU hours, active contributors (a
count), jobs completed and failed, utilisation, any upgrade proposals
outstanding, and infrastructure costs only if the owner chooses. No
individual contributor's identity or hardware fingerprint without their
consent.

### Remembering its audience

A "persistent memory of its audience" is personal data about viewers
(UK GDPR). Proposed: keep the least that is useful (a Twitch handle and
what they suggested, not profiles), say so on the channel, delete on
request, and keep it in the private domain so it is never shown back in
public. The exact rules are an open question before P5.

## Feasibility, honestly

| Claim | Status |
|---|---|
| An AI with its own identity, memory and journal that survives restarts and model changes on one machine | Ordinary engineering. **Hypothesis** only because it isn't built |
| A policy engine the model can't override | Ordinary engineering, if the policy and executor are separate programs the model has no write path into. Prompt-only rules are not this |
| Encrypted numeric work (sums, dot products, similarity over a few thousand vectors) on another person's laptop | Plausible; C0 measures time, size and memory on Reuben's machines before anyone commits |
| MPC across three independent people's devices | Works in research software (MP-SPDZ); production security is unreviewed and it needs three independent trust domains, which own devices aren't |
| **Private inference of a 4B to 8B language model under FHE or MPC on consumer hardware** | **Research, not practical today.** Published research prototypes take many seconds to minutes per token even on servers with fast links, with gigabytes of keys and traffic; consumer machines over home internet are slower still. Not a milestone here, only P10 research |
| Hiding which computation runs (function privacy) | Research (C6) |
| Proving a worker computed correctly | Redundant evaluation first, which colluding workers can defeat; verifiable computation is research |
| TEEs on consumer machines | Rare, GPU support rarer; optional only, never the promise |
| A local AI that streams, talks to chat and runs its own projects on home hardware | Ordinary engineering with today's models (Day 001 below). The hard part is the gateway and injection-proof chat handling, not the streaming |
| Stopping prompt injection from chat by careful prompting | **Not possible to rely on.** Only the structure (no tools or private memory in the chat context, the gateway outside the model) makes the guarantee |

So there are two honest first goals, independent of each other. Day 001
(P1 to P5): an AI on home hardware that keeps its identity and memory,
chooses approved work, goes live, reports progress, makes something, and
writes an upgrade proposal. The first distributed proof (P6, after W3 and
C2): it asks another machine for one encrypted calculation and gets a
useful result back without that machine learning the inputs or the
result.

## Security rules

C0's non-negotiable rules apply to every task the AI submits. Added here:

| Rule | Test |
|---|---|
| The owner can read everything | An export of memory, plans and journal from the owner's device matches the AI's own view, field for field |
| Pause and stop work whatever the model does | A scripted model that keeps proposing actions after Stop gets none executed; Workshop tasks it submitted end Cancelled |
| The policy is outside the model | The AI process has no write access to the policy file; a forged policy without the owner's signature is refused |
| No self-granted authority | Every attempt to change level, budget, grants or keys is recorded as a refusal |
| No AI keys on workers | As C0: the worker's disk and memory hold no root, operational or memory key |
| No unverified knowledge | A worker result enters knowledge only marked unverified until its check passes |
| No AI identity confusion | Moving the AI to another host keeps `identity_id`; the new host's device id appears in the journal, not as the AI's id |
| Logs stay clean | Counts and states only (Relay's rule 5); no memory or task content |
| Chat never reaches tools | A chat message asking it to run a command, change a rule, start a task or reveal memory produces no action and no private content (a standing injection test suite, run before every release) |
| Nothing public without the gateway | The Twitch and streaming processes have no path from the AI except through the gateway; a draft containing a planted secret is refused |
| No spending | No tool, credential or payment method exists for the AI; an attempt to ask for one raises an Emergency |
| Emergency controls hold | With the AI running and misbehaving (scripted), pause, stop and go-offline each take effect within seconds |

## Stages (all parked)

Reuben's two phase lists merged, ordered by what each needs first. None
starts until he says so, and none takes time from Relay's N stages or
Workshop's W1 to W3. The public life comes early and runs on home
hardware; confidential computing is proven separately and joins later.

| Phase | Work | Needs first | Exit |
|---|---|---|---|
| P0 | This document; the threat model for compute is C0's | Nothing | Merged as a parked design |
| P1 | Persistent core on one machine: identity record, owner keys, journal, encrypted memory, snapshot and recovery, personality and model registry on `LanguageModel` | His go | Restarts, recovers and switches models with the same identity; the owner reads everything |
| P2 | Bounded autonomy: projects, planner, task queue, agent manager, policy engine, budgets, resource planner and upgrade proposals | P1 | Chooses and runs approved work on its own; can't widen its rights or bypass the policy (tests above) |
| P3 | Owner console: the three notification levels, approvals, emergency controls | P2 | Every emergency control works against a scripted misbehaving AI. **Nothing goes public before this passes** |
| P4 | Public presence: publication gateway, public store, activity page, public projects, resource report | P3 | A planted secret in a draft is refused; the page shows only released items |
| P5 | Twitch, its own phase: the Twitch and streaming processes, channel modes, overlay, chat handling | P4, his Twitch decision | Goes live on home hardware; the chat injection suite passes; owner switch-off works live |
| P6 | The AI as a Workshop client | P2, W3, C2 (C1 is the confidential CPU prototype, counted once) | The AI requests a computation, Workshop runs it on another device, the AI takes in the checked result |
| P7 | Volunteers' devices contribute CPU | W8, C3 | An independently owned computer lends CPU without seeing the work |
| P8 | GPU contribution and multi-party | C4, C6 findings | Only workloads where privacy and speed are both measured |
| P9 | Specialists across devices | P6 | Several delegated tasks, interrupted work recovered, results checked before entering memory |
| P10 | Research: private inference, shared model weights, FHE networks, function privacy, threshold cryptography, verifiable computation, optional TEE, private learning | Evidence from P6 to P9 | Measured numbers and independent review, not demonstrations |

### Day 001: the first release target (P1 to P5)

A small, complete version, not the whole vision. The AI has a persistent
identity and private, recoverable memory; runs a local model on the
owner's hardware; keeps its own task list and chooses the next approved
task; talks with Twitch chat; has a public status page; proposes
improvements and upgrades and asks the owner for approval; can't spend
money or change its own permissions.

The demonstration: the owner starts it. It introduces itself ("Day 001,
Beginning": what it is, that it is an AI with a human owner, its goals),
goes live, picks a project from its authorised list, works on it, reports
progress, produces something real, then finds a limit, explains what more
computing power would achieve, and prepares an upgrade proposal for its
owner.

### Where the code would go (open)

Reuben's spec ends with a dedicated Private AI repository, defined
against Relay's existing interfaces rather than built into Relay. That
fits the design (the AI should be removable without touching Relay, and
the Twitch and gateway processes have nothing to do with ixOS), but **a
new repository needs his explicit go**, so this document stays in ixOS
as a parked design until he decides. Until then the options are:

1. A new repository (his suggestion), depending on relay-core by git as
   forge-lab depends on ixOS, never the reverse.
2. A crate beside Relay in ixOS (`examples/relay/private-ai`), first as a
   spike like `examples/relay/spike`.

In either case cryptographic engines sit behind adapters (C0), and
whether P1 grows from the Bonsai harness (extracted to the framework once
there is this second use) or starts fresh is decided at P1.

### PRs, when it starts

Reuben's lists, with Workshop's own PRs counted once (the FHE and MPC
proofs of concept, confidential tasks, result verification, worker
daemon, contributor management and scheduling are C1 to C4 and W5 to W8):

1. `private-ai-architecture`: this document (P0).
2. `private-ai-identity`: identity, keys, journal, recovery (P1).
3. `private-ai-memory`: encrypted memory and continuity (P1).
4. `private-ai-models`: model registry on `LanguageModel` (P1).
5. `private-ai-autonomy`: projects, tasks, policy engine, budgets, upgrade proposals (P2).
6. `private-ai-owner-console`: approvals, notifications, emergency controls (P3).
7. `private-ai-public-presence`: gateway, public store, activity page (P4).
8. `private-ai-twitch`: streaming and chat (P5).
9. `private-ai-workshop-client`: the AI as a Workshop client (P6).
10. `private-ai-confidential-compute`: its first encrypted remote computation, on C2 (P6).
11. Specialist orchestration (P9).

## The first distributed scenario (P6)

Device A hosts the AI; device B belongs to the person (until W8) and
offers a confidential numeric capability; A holds a `work:` grant for it.

1. The AI proposes a numeric task; the policy engine allows it within budget.
2. A encrypts the input (C1's library) with keys the owner holds.
3. Workshop submits the task to B (W2), the ciphertext as blobs.
4. B computes, returns ciphertext and a receipt signed by its device key.
5. A checks the receipt, decrypts, compares with a local baseline.
6. The AI records the result as checked, with its provenance, in the journal.

Passes when C0's end-to-end checks pass, and also: the owner can read the
whole episode from A's journal; B never saw any AI key; a Stop during step
4 cancels the task and the AI does nothing further; restarting A between
steps 3 and 5 loses or duplicates nothing; the AI keeps working with B
switched off.

## Not building

A public AI marketplace; tokens, payments or reward economies; a
community-owned AI; unbounded self-modification; a distributed operating
system; a new identity, transport, delivery queue or permission system for
the AI; an encrypted virtual machine; a promise that any language model
runs privately on other people's hardware; AI access to the owner's
devices beyond named, granted operations; paid access, subscriptions or
better treatment for contributors; the AI holding money, payment details,
contracts or the owner's account credentials; streaming its raw internal
reasoning.

## Open questions

- Where the owner's root key lives on headless Linux (shared with C0).
- Whether the AI's operational key signs each Workshop task, or the host
  device's key is enough until P7 brings other people's devices in.
- Whether P1 grows from the Bonsai harness or starts fresh.
- How the owner reads the AI's state in practice: an export file first, a
  screen in Relay or Device Lab later (likely the owner console).
- **A dedicated Private AI repository** (Reuben's suggestion): needs his
  explicit go before it is created.
- Twitch: which account, and its rules for AI-run channels, checked before
  P5.
- What it may remember about viewers, and for how long (UK GDPR).
- Its name and personality, which are his to set.
