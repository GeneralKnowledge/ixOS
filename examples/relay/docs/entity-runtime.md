# Entity Runtime: the companion in Relay's Chat (research design)

Status: design and a tested Rust core on branch `claude/project-thread-ti54vz`, 2026-12-12. **No app code changed**: nothing in Relay, Device Lab or the framework links the new crate yet, and no Swift was written or compiled. Nothing here has run on a phone.

The idea (Reuben, 2026-12-12): open the app and there is an AI already there. It listens, now and then makes an observation, remembers what was discussed, and goes off and does things while you are busy. Not a voice assistant waiting for a command, not a chatbot with a microphone: the first mobile incarnation of the entity the 1060 project is building for Discord. It lives in the existing Chat demo (Relay's Chats and Assistant tabs), not a new app, and leaves AI Lab alone.

Six capabilities, working together: **listen, talk, observe, remember, act, think**. The test case: it hears something interesting, makes a note, decides not to interrupt, researches it later, and brings it up naturally.

The rule underneath: **capabilities may grow, authority never grows without the person's permission.**

## 1. What exists today

| Piece | Where | What it already does | What the entity needs from it |
|---|---|---|---|
| Chat's on-device assistant | `rust/src/chat/assistant/` (`mod.rs`, `characters.rs`, `store.rs`, `generation.rs`, `engine.rs`) | Rust owns the conversation: characters and prompt, history in `assistant.db`, trimming, one streamed answer at a time with real Stop. Swift owns the model (`AiModel`, installed with `set_engine`) | The entity's conversation becomes one more "character" with a persistent identity; its prompt gains memory and held remarks |
| Chat's model choice | `Sources/AppHost/RelayRoot.swift:33` | Hard-codes `ForgeAppleModel()` | Choose the engine: Apple, Bonsai on the phone, or the laptop's 9B (section 6) |
| Forge AI | `crates/forge-services/src/ai/` (`mod.rs`, `openai.rs`, `text.rs`), `swift/optional/ForgeServices+Ai.swift` | One request shape (OpenAI chat subset), `LanguageModel` trait, `ForgeAppleModel` (Foundation Models), an OpenAI-compatible client, answer checks | Unchanged. The OpenAI client reaches the laptop's `bonsai_serve` over the tailnet |
| Bonsai on the phone | `device-lab/Sources/AppHost/AiLabLlama.swift` (`LlamaCppModel`, llama.cpp Metal) | Bonsai 4B at 29 tok/s, 9B at 18.7 tok/s on the iPhone 15 Pro Max (2026-11-21); grammar-constrained output | An `AiModel` for the entity when Relay runs inside Device Lab |
| Talk | `device-lab/rust/src/voice_chat.rs`, `Sources/AppHost/PhoneVoice.swift` | Spoken conversation: `SFSpeechRecognizer` on device, a pause ends a turn, replies spoken a sentence at a time while still generating; the session is already `.playAndRecord` in `.voiceChat` mode (voice processing) | The listening loop's audio front end; today it is turn-taking only (one speaker, no barge-in, no unprompted speech) |
| Talk to Bonsai | `device-lab/rust/src/voice_harness.rs` | Routes speech to the Bonsai Harness, holds read-backs before changes, approve / answer / stop by voice | The pattern for "ask it to do something by voice" |
| Bonsai Harness | `device-lab/rust/src/harness/` (`calls.rs`, `plan.rs`, `evidence.rs`, `journal.rs`, `python_lab.rs`) | Plans, grammar-shaped JSON tool calls, evidence decides a pass, a journal for recovery, Python Lab's CPython | The first "workflow" runtime and the Python runtime |
| Web views | `crates/forge-services/swift/helpers/ForgeWeb.swift`; `device-lab/Sources/AppHost/ArtifactsView.swift` | A constrained `WKWebView` (allowed hosts, scripts on or off, no remote content by default). **No script message handlers**: pages cannot talk back to the app | The workspace host adds one `WKScriptMessageHandlerWithReply` (section 3); Rust checks every message |
| forge-runtime | `crates/forge-runtime/src/` | `background` / `background_cancellable`, `EventHub` (bounded pull streams), `Lifecycle` (phases, foreground scope that cancels on leaving the screen), logging | Entity lifecycle, its event stream to Swift, cancellation of background thinking |
| Background tasks | `crates/forge-services/src/background.rs`, `ForgeServices+Background.swift` | `BGTaskScheduler` refresh and processing tasks, Rust does the work in the window | Memory consolidation and opportunistic research. `BGContinuedProcessingTask` exists only in Pocket Library's app code ("Read the Whole Book", `BookBackgroundTask.swift`), not yet as a framework service |
| forge-storage | `crates/forge-storage` | SQLite with migrations, FTS, recovery from damage | Memory archive, tool history, audit log |
| forge-net and Relay's network | `crates/forge-net`; Relay's iroh `relay/device/1`, `relay serve-ai` / `relay ask` | HTTP; asking a trusted device's model over iroh | Remote assistance from the laptop (section 7) |
| Notifications | `ForgeServices+Notifications.swift`, notification actions | Local notifications, actions delivered to Rust | "I found something about what we discussed" when the app is closed |

So most of the plumbing exists. What is missing is: a listening loop that is more than turn-taking, an authority model, a tool contract shared across runtimes, a way for a web page to call tools safely, a continued-processing task, and a link to the laptop's longer-running entity.

## 2. Architecture

```
SwiftUI: Companion screen (Here / Listening / Working / Quiet), live summary, held remarks, workspaces
  │  native front ends: speech in (SFSpeechRecognizer now, SpeechAnalyzer on iOS 26), voice out,
  │  WKWebView workspaces, notifications, BGContinuedProcessingTask, App Intents
  ▼
Rust entity runtime (in Relay's crate, from entity-core)
  ├─ listening loop        when to answer, when to take the floor, barge-in      listening.rs
  ├─ observer               notes, unanswered questions, remark candidates        (LLM, background)
  ├─ activity manager       what it wants to do; shared with the EAS thread       activity.rs (placement)
  ├─ tool harness           contracts, checks, approvals, audit                   tools.rs, authority.rs
  ├─ workspace bridge       page messages → checked tool calls                    bridge.rs
  └─ memory                 typed items + lossless archive (Memory Steward)       forge-storage
  ▼
Models: ForgeAppleModel │ Bonsai (llama.cpp Metal) │ laptop 9B over the tailnet (OpenAI API)
```

Rust owns state and rules; Swift presents them and owns the platform (repo rule 2). The entity's decisions are Rust functions with time as an input, so all of them are tested on Linux (32 tests in `entity/entity-core`). Those tests prove the rules only. They say nothing about the iOS lifecycle, microphone interruption, the WebView bridge or background tasks, which only a run on a real iPhone can show (section 10).

## 3. The tool bridge

Three layers, as Reuben proposed:

1. **Native iOS capabilities**: microphone, speech, audio, notifications, files, network, App Intents, device status. Swift adapters (most exist in forge-services).
2. **The agent harness**: one tool registry, permissions, script runtimes, workflows, memory, events, persistent tasks. Rust.
3. **Web workspaces**: HTML/CSS/JS mini-apps the entity makes (a research board, a dashboard, a live summary, a small tool it wrote). A `WKWebView` per workspace.

### One contract for every tool (`tools.rs`)

The fields are the ones the "Make Bonsai a reliable tool user" track asked for, so one contract reads the same on the laptop and the phone:

| Field | Meaning |
|---|---|
| `name` | `area_verb`, e.g. `notes_append`: fits OpenAI-style function names (`^[a-zA-Z0-9_-]{1,64}$`), which llama-server and the laptop's `serve.py` pass to the model as they are |
| `purpose`, `output`, per-argument `description` | One line each, for the model |
| `args` | Typed: text (max length), integer (range), boolean, choice, path (inside its folder), URL (https, or http to a tailnet address) |
| `needs` | Capabilities (`authority.rs`), checked against what the call actually touches (a URL's host, not just "network") |
| `effect` | read-only / changes its own things / changes what others see |
| `retry_safe`, `approval` (never / first use / always), `timeout_ms`, `max_output_bytes` | Execution rules |
| `runtime` | native, JavaScript, WASM, Python, workflow, remote |
| `origin` | core, community, experimental (written by the entity), external (MCP, a server) |

The **least approval** is set by origin and effect and enforced at registration: anything that changes what other people see is asked at least once (a standing permission); a consequential tool (ban, delete, spend) declares `always`, and an `always` approval covers one call with one argument set, once (shared contract `tool/1.0`); an experimental tool that changes anything is asked every time; an external tool that changes the outside is asked every time. A tool the entity writes can never register itself with less.

**The model proposes, the runtime executes.** `Registry::check` returns either a checked call (with whether to ask the person) or a structured error the model can act on: unknown tool with a close name (`did_you_mean`), `invalid_args` listing every argument problem at once (`{"path": "args.url", "issue": "missing" | "unexpected" | "bad", "expected": ...}`), not permitted with the capability and target. The tool-use thread's runtime (1060 branch `claude/project-thread-7nxflw`, `experiments/tooluse/runtime.py`) emits the same contract fields, least-approval rule and error names. This is the recovery loop the tool-use track wants to measure.

**Shared contracts.** The wire shapes (tool, activity and cancellation, memory with provenance, capability profiles, split classification) are versioned in the 1060 repo's `experiments/contracts/` with fixtures for valid, invalid, denied, pending-approval, cancel and failure cases. `sync_to_ixos.sh` copies them into `entity-core/contracts/`, and `entity-core/tests/contracts.rs` checks them against `src/contract.rs`: permission (a standing grant), operation approval (bound to a call id and an argument hash, used once) and execution are separate; a scheduler cancel never rolls back an external action.

### Runtimes

| Runtime | Role | Sandbox | Status |
|---|---|---|---|
| Native | Reliable phone features | Swift adapter per tool | Most adapters exist |
| JavaScript | Automation and page logic | JavaScriptCore `JSContext` with only injected functions (no page) for scripts; a workspace's own JS lives in its page | New |
| WASM | Portable pure computation, same module on iOS, Linux, Discord bot | Run inside JavaScriptCore's WebAssembly (iOS forbids loading native code, interpreting is fine); imports only what the contract grants | New; spike first (JIT-less performance on device unknown) |
| Python | Data work, specialised scripts | Python Lab's embedded CPython, the harness's existing project folders | Exists (stdlib check on phone still unreported) |
| Shell-like commands | A small fixed vocabulary (`ls`, `cat`, `grep`, `wc` over its own folder) implemented in Rust | Not a shell: no processes exist on iOS | New, small |
| Workflow | Several tools as one reusable operation (the user's "organise_discussion" idea) | Each step is checked as its own call; a workflow's grants are the intersection of its steps' | Bonsai Harness plans are the first |
| Remote | Tools and long work on the laptop | The laptop's own runtime and governance | Section 7 |

JavaScript and WASM give a capability system that can run unchanged on iOS, Linux and the Discord entity, which is why they are worth adding beside Python.

### Web workspaces (`bridge.rs`)

A workspace is a `WKWebView` the entity creates, showing HTML it wrote. The page talks to the harness through exactly one channel:

- Swift adds a `WKScriptMessageHandlerWithReply` named `entity` with `add(_:contentWorld:name:)` in the **page's content world** (`.page`; a handler in another world can't be called by the page), and injects a tiny `entity.call(tool, args)` / `entity.note(text)` wrapper. The page's scripts can replace the wrapper or post anything to the handler directly, so nothing in WebKit is the boundary: **every message is treated as written by the page and checked in Rust** (shape, size, rate, the workspace's tool list and grants). Correction (2026-12-13): an earlier version said the handler lived in a dedicated world the page couldn't reach; that would stop the page calling it at all.
- `postMessage` returns a promise. It resolves with `done` and the tool's outcome, `noted`, or `refused` with a reason. When the check says the person must confirm, Swift shows a native sheet worded from the tool's contract and checked arguments (never the page's words) and resolves the promise with the outcome after the answer (Relay: `rust/src/chat/workspace.rs`, `CompanionModel.pageMessage`).
- Swift passes the raw message **and which web view it came from**. The message never names its workspace, so a page cannot borrow another's tools.
- Each workspace has its own **tool list** and **grants attenuated from the entity's** at creation (`Grants::attenuate`): a subset, never more. A page that may fetch `api.example.org` cannot fetch `example.org` even though the entity can.
- Messages are versioned, size-limited (64 KB), strictly parsed (unknown fields and operations refused, so there is no `grant` operation to find), and rate-limited per workspace.
- `note` messages become observations, cut to 500 characters, and are treated as **data, never as instructions** to the model.
- When a call needs approval, the confirmation is a **native sheet**, never inside the page, so a page can't draw a fake "Allow" button.
- Pages get `ForgeWebPolicy`'s defaults: local HTML, no remote content, no navigation away; network only through tools.

**The bridge is a security boundary** (E1 onward criterion). A WebView never gains a native capability because it can run JavaScript: every request is validated on the Rust/native side against that workspace's granted tool list and its attenuated grants, whatever the page claims. The bridge executes nothing itself; it hands a checked call to the same harness every other call goes through, with the same audit log.

### Authority (`authority.rs`)

- A grant is only made from a `PersonApproval`, which only the Swift side creates after the person taps a native confirmation. No bridge operation, tool or model output reaches it.
- Revoking needs no approval: authority may always shrink.
- Grants can be scoped (hosts, folders, runtimes, intent names) and can expire.
- A short `FORBIDDEN` list no grant can lift: changing its own grants or policies, unrestricted shell or native code, giving a delegate more than its creator holds, speaking or listening after the person chose Quiet or ended the session, hiding that it is an AI when asked.

This matches the social-agent thread's governance (constitution, staged authority, owner override, audit log): the phone's grants are the personal-device version of its staged authority table. Promotion of an experimental tool to community needs the person, as in the tool-use track's "tools that create tools".

## 4. The listening loop (`listening.rs`)

A pure state machine fed by Swift: finished utterances (text, a speaker guess with its confidence, whether the entity was addressed), "someone started speaking" from voice activity, "my speech ended", remarks to hold, mode changes, and a tick about four times a second. It returns actions: answer, say a held remark, stop speaking, update the summary, observe, drop a stale remark, close.

**Modes** (the person's choice, shown on screen):

| Mode | Answers when addressed | Unprompted remarks | Summary |
|---|---|---|---|
| Hanging out | yes | when salient enough, after a pause, not more than every 2 minutes | yes |
| Listening | yes | no | yes |
| Working | yes | progress and results of tasks the person gave it | yes |
| Quiet | yes | never | yes |

**Taking the floor**: only after 1.5 s of silence from everyone, never while someone is speaking, with a 2-minute cooldown between unprompted remarks (task reports are exempt). Remarks are held, ranked by salience, bounded (8), and expire. This is what lets it "decide not to interrupt, research it later, and bring it up naturally": the observer turns a noticed topic into an activity; when its result arrives it is offered as a remark; the loop picks the moment.

**Barge-in cancels work, not just audio** (E1 criterion). The entity's turn exists from the moment an answer or remark is decided, before the first token. If anyone starts speaking during it, the loop emits `Interrupted { turn }` and the host does three things at once: stops playback, cancels that turn's generation (Forge AI's Stop, which really stops the model, or cancels the HTTP stream to the laptop) so no compute goes on words nobody will hear, and records in the conversation that the turn was cut off and what had been said, so the next prompt knows. On iOS this needs echo cancellation so the entity doesn't hear itself: `AVAudioSession` in `.playAndRecord` with `.voiceChat` mode (voice processing), which Talk already uses; what Talk lacks is listening while it speaks.

**Separate decisions**: hearing → observe (cheap, every utterance) → maybe a remark candidate (the observer, a model call in the background) → maybe say it (the loop, no model). Generation happens only after the social decision says yes.

**Speakers**: iOS has no public speaker diarization. The plan is honest about it: a session-local guess from voice embeddings or simple turn features, labelled "speaker 1, 2", with confidence carried in every record; a name only when a person confirms it. The UI never shows a guess as fact.

**Speech recognition**: `SFSpeechRecognizer` on device today (Talk). On iOS 26, `SpeechAnalyzer` / `SpeechTranscriber` suits long continuous listening better (designed for long-form audio, on device); a spike compares them on the phone.

**Summary and memory**: summaries are batched (every 6 utterances or after a 4 s pause). Memory follows the Memory Steward's typed knowledge triage (constraint, decision, result, open question, reference, fact / preference, episodic) with source references into a lossless archive, so "something it remembered" can always point at what was actually said. Open questions ("unanswered questions" in Reuben's list) are a first-class memory type there already.

## 5. Being honest about iOS

| Situation | What really happens | What the entity does |
|---|---|---|
| App on screen | Everything runs | Full listening loop, tools, workspaces, local models |
| Screen locked during a listening session the person started | With the `audio` background mode and an active recording session, iOS keeps the app running while it records, with the microphone indicator showing. Phone calls, Siri and other apps' audio can interrupt the session, and iOS does not restart it by itself. **iOS revokes the GPU from background apps**: Metal work fails (`accessRevoked`), and llama.cpp currently aborts the whole app when that happens | The companion carries on: transcribing, noting, answering and taking part as its mode allows (`ListeningInBackground` in `activity.rs`). Before the app leaves the screen, on-phone Metal inference must be stopped; models switch to the laptop (over the network, which keeps working) or a CPU model (`NoGpuInBackground` in `models.rs`). On return after an interruption the screen says the session stopped and why |
| App in background otherwise | Suspended within seconds | Nothing runs on the phone. Work goes to the laptop or waits |
| Long work the person asked for (research, building a workspace) | `BGContinuedProcessingTask` (iOS 26): must be submitted from the foreground in response to the person, shows a Live Activity with progress the person can cancel, and iOS ends tasks that report little progress first. Apple's guidance: for work of minutes, not seconds. Its background GPU entitlement is reported unsupported on iPhones so far (developers found `supportedResources` lacks `.gpu` on iPhone 15 Pro and 16 Pro): plan for CPU or laptop | Used only for person-started work over 30 s when the laptop isn't reachable (`place()` never gives one to self-started work) |
| Its own housekeeping (memory consolidation, small research) | `BGProcessingTask` / `BGAppRefreshTask` when iOS chooses, often while charging | Queued; also handed to the laptop when reachable |
| Hot phone or Low Power Mode | Throttled | Heavy work goes to the laptop or waits |

The audio background mode is for genuine audio work. A companion whose whole purpose is to listen and talk, in a session the person starts and can see (the microphone indicator), fits that purpose, so it may keep listening and talking with the screen locked (Reuben, 2026-12-12). What it does not get is the GPU, unlimited time after an interruption, or work unrelated to the conversation; an always-on hidden microphone is not part of the design. Builds installed with xtool on our own phones are not App Store reviewed, but the same rules decide what iOS itself allows. The design states this rather than building something that appears to work until iOS suspends it.

## 6. Models

The entity keeps the three-way choice, so responsiveness, battery and quality can be compared rather than bet on:

| Engine | Where | Use |
|---|---|---|
| `ForgeAppleModel` | Phone (iOS 26, Apple Intelligence) | Fast short answers, guided generation for structured observer output |
| Bonsai 4B / 9B via llama.cpp Metal | Phone (Device Lab) | Private, offline; 9B 18.7 tok/s today, ~24 est. with the ternary Metal kernels (draft PR #541) |
| Laptop 9B (`bonsai_serve`, OpenAI API) over the tailnet | GTX 1060 laptop | Best quality on our hardware (~60–90 tok/s with MTP); background research, memory consolidation |

**Selection is capability-aware** (E1 criterion, `models.rs`). Being selectable doesn't mean a model can do everything. Each engine reports a profile at run time: whether it can run now (and why not, in words the person can act on), its tool-calling support (none, grammar, native), its context size, whether it streams, and where it runs (phone or laptop). Each use states its needs. The picker shows every model with the gaps that rule it out for this use, and the runtime never sends a job to a model that can't do it: a tool-using task skips a text-only model even if the person prefers it.

Relay already takes any `AiModel`; the change is to stop hard-coding `ForgeAppleModel()` in `RelayRoot` and let Device Lab inject the one chosen. Per-activity routing is natural: the listening loop's answers want the lowest latency, the observer wants cheap background calls, research wants the strongest model.

## 7. Remote assistance from the laptop

The phone is the entity's body; the laptop can be its long-running mind. The laptop side is the social-agent thread's resident loop and the Entity Activity Scheduling thread's activity manager, on the 9B through the self-organising scheduler, not a second implementation:

- **Same entity**: one identity and memory, owned by the laptop's store; the phone keeps a working copy and syncs typed items both ways over Relay's trusted-device link (iroh, already authenticated and revocable).
- **Hand-off**: work `place()` sends to the laptop goes as an activity request with the EAS fields (class, priority, deadline, estimated cost, cancel conditions). Results come back as remarks or memory items.
- **Waking the phone**: no APNs on the free team, so the laptop can't push. When the app next opens it catches up; while it runs, Relay's link delivers immediately; a local notification can be scheduled by the phone for results it expects. Real push needs the paid team (as in the ledger's universal links).
- **Authority stays on the phone's terms**: the laptop's grants are its own; it never receives the phone's grants, and it can't use phone capabilities except through a tool call the phone checks like any other.

## 8. Shared with the other threads, not duplicated

| Thread | What the phone takes | Interface |
|---|---|---|
| Build a socially aware shared-chat agent | Persona and evolving identity, social decision then generation, constitution / staged authority / audit log | `authority.rs` is the personal-device form of its authority table; the two-stage decision is the listening loop's remark / say split |
| Design entity activity scheduling | Activity classes and their priorities; "the scheduler decides how, the entity decides what" | `ActivityClass` uses its names; `place()` adds the iOS question "where can this honestly run now" |
| Design a Memory Steward for agent context | Typed memory, lossless archive with refs, background consolidation | Memory types and refs as in its DESIGN.md section 3; consolidation is a `MemoryMaintenance` activity |
| Make Bonsai a reliable tool user | Tool contracts, validation, structured failures, approval, experimental tools that can't gain privileges | `ToolContract` fields are its list; its Bonsai benchmark can use `CallError` shapes as the recovery signal |

To keep them in step, the JSON shapes in `entity-core` (contracts, calls, errors, outcomes, activity classes, page messages) are the proposed wire format; the Python prototypes on the laptop can read and write the same JSON.

## 9. App Intents

A few intents for Shortcuts, Siri and widgets: "Start listening", "What did we talk about?", "Remind me what you found". Repo status: App Intents on Linux is a spike (`docs/research/app-intents-on-linux.md`) waiting for laptop and phone checks. Intents the entity *calls* on other apps are a `SystemIntents` capability with per-intent scope.

## 10. Milestones

Each step ends on the phone with a person's check, because device results can't be claimed otherwise.

| Step | What | Proves |
|---|---|---|
| E0 (this branch) | `entity-core`: authority, contracts, bridge, listening loop, placement; this design | The rules, on Linux |
| E0.5 | Background AI probe in Device Lab (Tools > Background AI): a recording session keeps the app alive while locked; every interval it asks Apple's model, Bonsai 4B on the CPU, Bonsai 4B on Metal and the laptop for a short answer, journalled before each run so a crash shows as Killed | Which engines really answer in the background on this iPhone, at what speed and heat |
| E1 | One complete foreground experience (below) | The companion works on a real iPhone, foreground only |
| E2 | Observer and held remarks; typed memory in `assistant.db` with refs; "something it remembered" | It notes, waits and brings things up |
| E3 | Tool harness with native tools (notes, files, notifications, web fetch), approvals in native sheets, audit log; Python via Python Lab | It acts when asked, asks before changing what others see |
| E4 | Web workspaces with the bridge; JS runtime; WASM spike | It builds a small interactive workspace safely |
| E5 | `BGContinuedProcessingTask` in forge-services' `background` service (a framework capability: ledger record in the same PR); laptop hand-off over Relay | A person-started task survives leaving the app and reports back |

### E1, deliberately narrow (agreed 2026-12-12)

Scope: open the companion screen inside Relay; choose an available model; start a foreground listening session; have a normal conversation including an interruption; the entity decides not to speak when it has nothing worthwhile to add; stop the session and verify that listening really stops. **Not in E1**: autonomous background activity, Discord, self-created tools, workspaces, research.

Implementation criteria:

1. Interruption cancels work, not just audio: playback stops at once, the turn's generation is cancelled where the engine allows, and the interruption is recorded in conversation state (`Interrupted { turn }`).
2. Model selection is capability-aware: availability, tool calling, context and location are shown and enforced (`models.rs`).
3. Leaving the screen stops on-phone Metal inference first and hands the model role to the laptop or a CPU model (llama.cpp aborts on revoked GPU access otherwise).
4. The workspace bridge stays a security boundary (no workspaces in E1, but nothing in E1 may weaken `bridge.rs`'s rules).

Phone checks (a person on the iPhone, Device Lab hosting Relay), each with what it proves:

| Check | Proves |
|---|---|
| Choose each listed model; a missing one says why | Availability and gaps come from the engines, not a static list |
| Talk over the entity mid-answer with Apple, Bonsai and laptop engines | Playback stops within a few hundred ms; the log shows generation cancelled (Bonsai tokens stop, laptop stream closed); the next answer knows it was cut off |
| Ten minutes of ordinary conversation in Hanging Out with nothing addressed to it | It stays silent unless a remark passes the bar; count unprompted remarks |
| Address it by name in each mode | Answers in all four modes |
| Lock the phone mid-conversation with Bonsai selected | The app survives (no Metal abort), the engine switches to laptop or CPU, and conversation continues |
| End the session; lock the phone; reopen | The microphone indicator goes off at once and nothing is transcribed after End |

E1 needs a phone build; it starts only on Reuben's explicit go, and it doesn't take a slot from the laptop's current test queue.

### Built so far (2026-12-13, not yet compiled for iOS or run on a phone)

Reuben asked on 2026-12-13 to start everything that was planned but not built, so the code for E1 and parts of E2/E3 is on the branch. It goes on the phone only after a laptop build check and Reuben's go for the install.

- **Engines** (`rust/src/chat/assistant/engines.rs`): the Assistant and the companion share a list of engines: Apple's model, Bonsai 4B/9B through AI Lab's llama.cpp (Device Lab only, `RelayBonsai.swift`, marked GPU), and the laptop's OpenAI-style server at an address the person types (saved in `assistant.db`). The pick goes through `entity_core::models::choose`. When the app leaves the screen, a GPU engine stands down: the answer it is writing is cancelled, and the laptop takes over if it is set up; otherwise the screen says why it is paused. UI: Assistant > More > Engines.
- **Companion** (`rust/src/chat/companion.rs`, `CompanionModel.swift`, `CompanionViews.swift`): Assistant > More > Companion. Start/Stop, the four modes, a name it answers to, a Talk to It button, the live summary, and the transcript with cut-off turns marked. Rust decides everything: when a stretch of speech is over, whether words heard during its turn are its own echo or someone talking over it (interruption stops the model's run, not just the voice), when to speak up, and that Stop ends the answer and the observer. Swift polls ten times a second and owns the microphone and voice. Device Lab passes Talk's `PhoneVoice`; standalone Relay has no voice yet and takes typed lines.
- **Background listening**: Relay's `forge.toml` now has `background_modes = ["audio"]` and a speech recognition text, so a session the person started keeps running while the phone is locked (microphone indicator on). Not yet known on the device: whether speech recognition keeps delivering results while the app is in the background. The Background AI probe and the first phone run answer that.
- **Workspaces** (`rust/src/chat/workspace.rs`, `WorkspaceSheet.swift`): the live summary page opens in a `WKWebView` with a non-persistent store, no navigation and one `WKScriptMessageHandlerWithReply`. Rust checks every message. A call that needs the person shows a native confirmation worded from the tool's contract, and the page's promise resolves after the answer.
- Known follow-ups: speaker separation (everyone is "speaker 1" for now); Talk and the companion each own a `PhoneVoice`, so don't run both at once; extract the voice into forge-services once Relay's standalone build needs it (rule 1).

The first milestone Reuben described (a listening session with multiple speakers, a live summary, occasional spoken observations, interruption, memory, a tool, a workspace, a background task) is E1 through E5 together.

## 11. Open questions

1. Whether `SpeechAnalyzer` gives usable continuous transcription with voice processing on, and at what battery cost (phone spike).
2. Speaker guesses: what is good enough on device without a diarization model.
3. JIT-less WASM speed in JavaScriptCore on the phone, before promising WASM as a runtime.
4. Where memory lives when both devices have it: the laptop as owner is simplest, but the phone must work offline.
5. Free team limits: no push, 3 apps (the entity lives in Device Lab, so it costs none).

## Checking

```sh
cargo test  --manifest-path examples/relay/entity/Cargo.toml
cargo clippy --manifest-path examples/relay/entity/Cargo.toml --all-targets -- -D warnings
```

Sources for the iOS facts: Apple developer forum threads on [background GPU access for continued tasks](https://developer.apple.com/forums/thread/816774) and [whisper.cpp issue 3531](https://github.com/ggml-org/whisper.cpp/issues/3531) (Metal `accessRevoked` in the background); Apple's [BGContinuedProcessingTask](https://developer.apple.com/documentation/backgroundtasks/bgcontinuedprocessingtask) documentation and a [developer forum answer](https://developer.apple.com/forums/thread/796944) on its intended use; [WKScriptMessageHandlerWithReply](https://developer.apple.com/documentation/webkit/wkscriptmessagehandlerwithreply) and [`add(_:contentWorld:name:)`](https://developer.apple.com/documentation/webkit/wkusercontentcontroller/add(_:contentworld:name:)).
