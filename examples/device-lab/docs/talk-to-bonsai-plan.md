# Talk to Bonsai: give Bonsai a project by voice

Status: **proposal** (2026-11-29). Talk (#520, #525) passed its phone checks the same day. In his review of #520, Reuben pointed to this as the opportunity: "speak to Bonsai, ask it to work on a project, watch it plan and execute the task, inspect the result and approve the changes, all from one interface". Nothing in this plan is built yet.

## The goal

You're in Talk, chatting as usual. You say something like "Can you get Bonsai to write a little expenses tracker with tests?" Talk checks it understood, in one sentence, and you say yes. From then on:

- Bonsai plans the work in Python Lab, with the same harness, plan, checks and evidence as Plan My Task.
- Talk tells you what's happening in short spoken updates: the plan is ready, a task passed, something failed and it's retrying, it needs an answer from you, it's finished.
- You can approve the plan, answer its question, ask how it's going or stop it, all by voice.
- When it finishes, Talk says what the evidence shows (for example "all 6 tests pass, and it made 3 files"), and the screen opens the project.

**Nothing new decides that the work is done.** The harness still owns the workflow, and Python's own output still decides a pass. Talk only carries words between you and the harness.

## Who does what

| Part | Job | Where |
|---|---|---|
| Talk's conversation model | Talks with you, recognises when you're handing over a project, and turns harness events into short spoken sentences | Apple's on-device model (see "One model at a time") |
| Bonsai Harness | Plans, writes code, runs it, checks evidence and recovers, exactly as now | Unchanged: `harness/` and Bonsai 4B or 9B |
| `voice_harness.rs` (new) | The bridge. It holds the hand-over rules, decides which harness events are worth saying, matches spoken approvals and answers, and keeps the job's state | Device Lab's Rust crate, beside `voice_chat.rs` |
| Swift | Shows the plan and progress inside Talk, and opens the project at the end | `VoiceChatView` gains a job card; no new screen |

Rust owns the rules, as everywhere else: Swift only moves words and taps. Everything stays in Device Lab. Nothing moves into forge-services until a second app needs it.

## One model at a time

Bonsai's harness keeps a llama.cpp context loaded for the whole job, with its cached state between turns (H2). A second Bonsai context for the conversation would roughly double the memory and compete for the GPU on every turn. So **while Bonsai is working, Talk talks with Apple's on-device model.** It is fast, it lives outside the app's memory, and it is already Talk's default. If Talk is set to Bonsai when a job starts, it says it is switching and switches back when the job ends. On a phone without Apple Intelligence, Talk stays quiet while Bonsai works: the job card shows progress, and you can still say "stop" or answer a question.

## Stages

Each stage ends with a short phone check in the combined Device Lab build.

### V1: hand over a project by voice

- **The conversation model spots a hand-over.** When what you said asks for work in Python Lab, it answers with a structured hand-over (the request in your words plus a project name) instead of a reply. Apple's model returns it as a `@Generable` value. In Rust it is a narrow action, the same way the harness constrains Bonsai's tool calls.
- **Talk reads the request back and waits for a clear yes.** For example: "I'll ask Bonsai to build an expenses tracker with tests in a new project called expenses. Shall I?" Only a plain yes ("yes", "go ahead", "do it") starts the job. Anything else continues the conversation.
- **The job starts as Plan My Task does:** `start_custom_plan` with Bonsai 4B or 9B, whichever is downloaded, preferring the 9B. Plans wait for approval (the default).
- **Phone check:** ask for something small by voice ("a function that checks if a number is prime, with tests"). The plan should appear in Talk.

### V2: hear progress, and approve or answer by voice

- **Spoken updates.** `voice_harness` turns `HarnessSnapshot` changes into short spoken lines, one per event worth hearing:
  - Plan ready: "Bonsai has a plan in 4 steps: …", giving the task titles, at most 4.
  - Each task passed or failed.
  - A retry or replan.
  - Blocked, with the question.
  - Finished, failed or stopped, with the evidence.

  Intermediate steps (each file write, each run) stay on screen, not in your ear. Updates queue behind whatever Talk is saying and never interrupt you.
- **Approving the plan by voice.** "Go ahead" or "approve it" calls `continue_plan`; "no" or "scrap it" calls `discard_plan`. The phrases are fixed, and Talk confirms what it heard before it acts ("Starting the plan"). The on-screen button works too.
- **Answering a blocked question.** Your next turn after the question goes to `answer_plan`, read back first.
- **Stopping.** "Stop Bonsai" stops the job at once. Talking over an update only stops the update, not the job.
- **Phone check:** the prime task, with the plan approved by voice. Each task's result should be spoken, and the result at the end.

### V3: ask how it's going

- Questions like "What's it doing?", "How far along is it?" or "Why did that fail?" are answered by the conversation model from a short status built in Rust: the plan, which task it's on, the last evidence and the last error line. The conversation model never sees the whole transcript, only facts the harness already keeps.
- **Phone check:** while a task runs, ask "how's it going?". The answer should name the current task.

### V4: the result

- On completion, Talk reads the request's own check (the test counts, the files made) and the screen opens the project in Python Lab's file list. For example, "Read me the code" reads the main file aloud with code punctuation tidied up, and "Run it" runs it in Python Lab.
- **Tests First by voice:** "Write the tests first" starts `start_custom_tests_first`. When the tests are written, Talk reads the test names and says "Check them on screen". Approving stays a tap, because tests need reading, not listening.
- **Phone check:** Reuben's expenses task (H8, word for word) by voice on the 9B, recording the time it took and whether it finished.

## Safety rules

- **Voice never does more than the screen can.** Network access stays per project and off by default, and voice can't change it.
- **Every action that changes something is read back before it happens:** starting a job, approving a plan, answering a blocked question.
- **Speech recognition mishearing "go ahead" can't approve on its own.** Talk only acts on the fixed phrases above, and only while a plan is waiting.
- **What you say still never goes into logs** (Rule 5). Logs keep only counts and states.

## Open questions for Reuben

1. **Talking while Bonsai works.** Is Apple's model the right conversational voice during a job, as proposed? The alternative is to keep Talk quiet until the job needs you.
2. **Approving plans by voice.** Is that enough, or should plan approval always be a tap, like tests?
3. **Order of stages.** The proposal is to build V1 and V2 together as the first PR, because V1 alone shows a plan you can't approve by voice.

## Not in this plan

- The laptop's GTX 1060 as Bonsai's engine, or as Talk's voice. That's a separate AI Lab step (A1).
- Better recognition with SpeechAnalyzer (iOS 26).
- Talk in the background. It stays foreground only, so a long job keeps the screen on while Talk is open. The harness keeps working if you leave Talk, as it does now.
