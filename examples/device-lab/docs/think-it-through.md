# Think It Through: better answers from Bonsai without new weights

Status: **first slice built** (2026-12-15, Reuben's ask: bring the planned capability techniques to iOS, planning and thinking first, and have it show and say what it is doing). Rust tested on Linux against python3 with a scripted model; Swift not compiled yet; nothing run on the phone yet.

## Why

The 1060 lab's Bonsai capability study (1060 repo, draft PR 47) separates three things: what the model has learned, how well we get it to use it, and what the whole system can do with tools and checks around it. Its first stage changes no weights: task contracts, planning, multiple attempts, checks that are code rather than another model's opinion, working memory, adaptive effort and a selective second opinion. Those are wrappers, so they fit the phone as they are. Bonsai Harness already does this for building Python projects; Think It Through does it for single questions: maths, logic, code, following instructions and facts.

The laptop measures which techniques help, on a frozen benchmark. Until it reports, **every technique has its own switch** and no default is a finding.

## What a run does

The harness owns the steps; the model makes one decision at a time, each under a GBNF grammar so every answer parses.

| Step | What happens | Switch |
|---|---|---|
| Read the question | Plain rules (no model time) decide the kind (maths, code, logic, instructions, fact, general) and the effort, and say why: a short fact gets Quick, something checkable gets Careful, many conditions get Thorough | Effort: Auto, Quick, Careful, Thorough |
| Task contract | Four lines: the outcome, what it may rely on, what correct looks like, what to do if it can't establish an answer (say so, never invent) | Task contract |
| Use a tool | Bonsai chooses one tool (or none) under a grammar: **calculate** (Python with `math`), **clock** (date, time, weekday, time zone), **sun** (sunrise, solar noon, sunset, day length where the phone is, today or tomorrow) or **location**. The harness runs it and hands the facts to every later turn as "use these exactly; don't guess". If Bonsai picks none for a question about now or here, it is told once that only the phone knows and chooses again. A calculation also checks the answer when Bonsai wrote no check of its own | Use the phone's tools |
| Plan | 1 to 5 short steps (`{"steps": [...]}`), shown before answering (Careful and Thorough) | Plan first |
| Think | Qwen's thinking mode, up to a token budget, then the answer in its own turn with the thinking handed to it | Thinking (off by default: it costs phone time) |
| Answer | `{"move", "work", "answer", "confidence", "check"}`: a short working, the answer, its confidence and a Python check | |
| Check in Python | Maths and logic: the check works the result out again and prints it; it must equal the answer. Code: the answer runs, then its asserts. Instructions: asserts over `answer` (counts, format). Facts and general questions: nothing to run. Runs in the embedded CPython with Bonsai Harness's guard (no network, no writes outside a scratch folder, no processes) and a 10 s limit | Check in Python |
| Fix | A failed check goes back with exactly what failed ("your answer is 24 but your own calculation printed 36"). The model chooses: fix it, try a new approach, or say it can't establish it | |
| Other approaches | Thorough (and Auto after a failed check, low confidence or giving up) runs up to 3 attempts, each told a different way in (work backwards, test each candidate, estimate first). Stops early once Python agrees, or when two unverifiable attempts agree | |
| Working memory | OBJECTIVE / KNOWN / ESTABLISHED / UNRESOLVED / NEXT, kept by the harness from what happened (not a summary the model writes), shown on screen and given to each new attempt instead of the whole history | Working memory |
| Second opinion | For an answer Python couldn't confirm: one small job, "find the single most likely mistake"; if it names one, the model decides whether the criticism is valid. An answer it overturns stops counting towards agreement | Second opinion (Thorough only) |
| Choose | Checked in Python, else attempts that agree, else one unchecked answer, else Unsure (failed checks, low confidence, or it said it couldn't) | |

## The phone knows things a model shouldn't guess (added 2026-12-15)

Reuben: the model should realise it needs a calculator, shouldn't guess the time, and should give the real sunset, because an iOS app has far more native information than a chat model. So questions about now or here are their own kind (**Here and now**): Auto gives them Quick effort and a tool, and their answer is marked **From the phone**, not checked or guessed. Sunrise and sunset are worked out on the phone (the sunrise equation, NOAA's simplified form, within a few minutes of published tables: tested against London at midsummer, Sydney at midwinter and Tromsø's polar night) from Core Location (a kilometre's accuracy is plenty; a fix up to 30 minutes old is reused; location permission is asked the first time) and the time zone Swift passes before each run. Nothing leaves the phone. New samples: a percentage (calculator), today's sunset and today's weekday, judged against the tool's own answer.

Next native facts worth adding the same way: battery and thermal state, calendar events and reminders (with permission), a reverse-geocoded place name, the weather (WeatherKit needs a paid team), units and currency from the locale.

## Showing and saying what it does

Every step is a row with an icon and one sentence that changes from what it is doing ("Checking the result in Python") to what it found ("The check failed: your answer is 24 but your own calculation printed 36"); tap a row for the plan, the working, the check's code and output. A status line says what is happening now, the model's text streams below it, and the working memory opens underneath. With **Say each step aloud** on (the default), the phone speaks each step as it starts and the answer at the end (AVSpeechSynthesizer, ducking other audio). The transcript can be shared.

## Comparing settings on the phone

Nine samples of our own (not benchmark items: the 1060 repo's frozen benchmark keeps its texts out of a public repo) with known answers: two maths, logic, code, instructions and a fact. A sample run says whether the answer is right, judged by the harness (a value, or hidden asserts), not by the model's own check. **Recent runs** lists each with its outcome, right or wrong, model calls, time and the settings it ran with, so the same sample can be run with a switch on and off. The **Scripted** model replays known answers for every sample, including a deliberate slip on the ages sample that the check must catch and the fix must correct, so the first sitting proves the steps, the Python checks and the voice before Bonsai is involved.

## Where it lives

- Rust: `rust/src/reasoner/` (`triage.rs` kind, effort and contract; `run.rs` the steps, grammars and parsing; `check.rs` Python checks and answer comparison; `samples.rs`; `settings.rs`, kept in Application Support). It reuses Bonsai Harness's `PythonHost` and guard (`python_lab::guarded_check`).
- The model: a new foreign trait `ReasonerModel`, like `HarnessModel` with one more argument, `answer_prefix`: what the model's turn starts with instead of the empty thinking block. `"<think>\n"` lets it think; a closed block with text hands it its earlier thinking, so the answer turn continues the same prompt and llama.cpp's saved state is reused. `LlamaCppModel` implements it (`AiLabLlama.swift`).
- Swift: `ThinkItThroughModel.swift` (Foundation and Observation only), `ThinkItThroughView.swift`, `Narrator.swift`, a Tools entry.

## Phone sitting (needs the iPhone; next combined Device Lab build)

1. Scripted, each sample: all six right; ages shows the failed check, the fix and the passed check; the voice says each step.
2. Bonsai 9B, Auto, each sample; then the same with Thinking on. Record right or wrong, time and model calls from Recent runs.
3. Stop during thinking and during a check.
4. Check that thinking ends at `</think>`. If llama.cpp doesn't print that tag (it renders tokens without special ones), the thinking row will contain the answer too and the thinking budget is used up every time; the fix is to stop on the tag's token in Swift.

## Not done yet

- Retrieval (documents, earlier solutions) and a constraint solver for logic.
- Bringing it into Relay's chat and the companion, and to the laptop model (it needs `answer_prefix` over the OpenAI API: `chat_template_kwargs` and a prefilled assistant turn).
- Choosing the effort with the model's own uncertainty (token probabilities) instead of rules.
- Defaults from the 1060 measurements, once they report.
