# Talk to Bonsai: give Bonsai a project by voice

Status: **V1 and V2 built** (2026-11-29), in the PR that adds this plan. Talk (#520, #525) passed its phone checks the same day. In his review of #520, Reuben pointed to this as the opportunity: "speak to Bonsai, ask it to work on a project, watch it plan and execute the task, inspect the result and approve the changes, all from one interface". He chose it as Talk's next step and accepted the recommendations below (20:07). The Rust is tested on Linux. The Swift has not been compiled yet, and nothing has run on the phone.

## The goal

You're in Talk, chatting as usual. You say something like "Can you get Bonsai to write a little expenses tracker with tests?" Talk checks it understood, in one sentence, and you say yes. Naming Bonsai is what makes it a job, so an ordinary chat about code never starts one. From then on:

- Bonsai plans the work in Python Lab, with the same harness, plan, checks and evidence as Plan My Task.
- Talk tells you what's happening in short spoken updates: the plan is ready, a task passed, something failed and it's retrying, it needs an answer from you, it's finished.
- You can approve the plan, answer its question, ask how it's going or stop it, all by voice.
- When it finishes, Talk says what the evidence shows (for example "all 6 tests pass, and it made 3 files"), and the screen opens the project.

**Nothing new decides that the work is done.** The harness still owns the workflow, and Python's own output still decides a pass. Talk only carries words between you and the harness.

## Who does what

| Part | Job | Where |
|---|---|---|
| Talk's conversation model | Talks with you about everything else, and answers ordinary questions while Bonsai works | Apple's on-device model (see "One model at a time") |
| Bonsai Harness | Plans, writes code, runs it, checks evidence and recovers, exactly as now | Unchanged: `harness/` and Bonsai 4B or 9B |
| `voice_harness.rs` (new) | The bridge (`VoiceJob`). It recognises a hand-over, holds the read-back every change waits on, matches spoken approvals, answers and stops, says how it's going, and turns the plan's changes into short spoken lines | Device Lab's Rust crate, beside `voice_chat.rs` |
| Swift | Shows the plan and progress inside Talk, and opens the project at the end | `VoiceChatView` gains a job card; no new screen |

Rust owns the rules, as everywhere else: Swift only moves words and taps. Everything stays in Device Lab. Nothing moves into forge-services until a second app needs it.

## One model at a time

Bonsai's harness keeps a llama.cpp context loaded for the whole job, with its cached state between turns (H2). A second Bonsai context for the conversation would roughly double the memory and compete for the GPU on every turn. So **while Bonsai is working, Talk talks with Apple's on-device model.** It is fast, it lives outside the app's memory, and it is already Talk's default. If Talk is set to Bonsai when a job starts, it says it is switching and switches back when the job ends. On a phone without Apple Intelligence, Talk stays quiet while Bonsai works: the job card shows progress, and you can still say "stop" or answer a question.

## Stages

Each stage ends with a short phone check in the combined Device Lab build.

### V1: hand over a project by voice

- **Rust spots a hand-over.** You name Bonsai and ask it to build, write, make, create, fix or add something ("Bonsai, write…", "Can you get Bonsai to build…"). The request is what follows, in your words, and the project is named from its first two content words ("expenses tracker" becomes `expenses-tracker`, with a number added if that name is taken). Rules in Rust rather than the conversation model deciding means the same words always do the same thing, and it is tested on Linux. If a small model ever needs to spot requests that don't name Bonsai, that would be a later change.
- **Talk reads the request back and waits for a clear yes.** For example: "I'll ask Bonsai to build an expenses tracker with tests in a new project called expenses. Shall I?" Only a plain yes ("yes", "go ahead", "do it") starts the job. Anything else continues the conversation.
- **The job starts as Plan My Task does:** `start_custom_plan` in a new Python Lab project, never one of yours. It uses the Bonsai model chosen on the Bonsai screen, or the 9B if that one isn't downloaded. Plans wait for approval (the default).
- **Talk only touches its own job.** It reads out, approves, drops and answers only the plan its job started. If the Bonsai screen moves to another project, Talk says to open the job's project there to carry on; "stop Bonsai" still works. Ending Talk or starting a new conversation drops a hand-over or answer still waiting for its yes, but not a job Bonsai is on.
- **Phone check:** say "Bonsai, write a function that checks if a number is prime, with tests", wait for the read-back and say "yes". The plan should appear in Talk.

### V2: hear progress, and approve or answer by voice

- **Spoken updates.** `voice_harness` turns `HarnessSnapshot` changes into short spoken lines, one per event worth hearing:
  - Plan ready: "Bonsai has a plan in 4 steps: …", giving the task titles, at most 4.
  - Each task passed or failed.
  - A retry or replan.
  - Blocked, with the question.
  - Finished, failed or stopped, with the evidence.

  Intermediate steps (each file write, each run) stay on screen, not in your ear. Updates queue behind whatever Talk is saying and never interrupt you.
- **Approving the plan by voice.** "Go ahead" or "approve it" calls `continue_plan`; "no" or "scrap it" calls `discard_plan`. The plan-ready line ends "Shall I start it?", which is the read-back: only one of the fixed phrases, said while that plan waits, approves it, and Talk says what it is doing as it acts ("Starting the plan"). The on-screen button works too.
- **Answering a blocked question.** Your next turn after the question goes to `answer_plan`, read back first. "Stop Bonsai" is checked before anything else, so it stops the job even while an answer waits for its read-back.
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

## Decided (Reuben, 2026-11-29: "Go with your recommendations")

1. **Talking while Bonsai works:** Apple's model is the conversational voice during a job. Talk switches to it when the job starts and back when the job's last words are said.
2. **Approving plans by voice:** yes, with the fixed phrases and a read-back. Approving tests (V4) stays a tap.
3. **Order of stages:** V1 and V2 are built together as the first PR. V3's "how's it going" is answered from the plan's facts in Rust already. Answering it with the conversation model is still V3.

## Not in this plan

- The laptop's GTX 1060 as Bonsai's engine, or as Talk's voice. That's a separate AI Lab step (A1).
- Better recognition with SpeechAnalyzer (iOS 26).
- Talk in the background. It stays foreground only, so a long job keeps the screen on while Talk is open. The harness keeps working if you leave Talk, as it does now.
