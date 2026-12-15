//! One run: read the question, write the contract, plan, answer, check in
//! Python, fix, try other approaches, ask for a second opinion, choose.
//! Every step is shown (and can be said aloud) while it happens.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use forge_services::ai::{AiError, ChatMessage, ChatRequest, Collect, TextOut};
use serde_json::Value;

use crate::harness::python_lab::PythonHost;

use super::check::{check_answer, same_answer, Verdict};
use super::settings::{ReasonerEffort, ReasonerSettings};
use super::tools::{run_tool, suggested, Facts, ToolResult, TOOLS};
use super::triage::{contract, triage, Budget, CheckMode, ReasonerTaskKind};
use super::{ReasonerOutcome, ReasonerStepKind, ReasonerStepState, Recorder, Thinker};

/// Longest plan step, and most steps.
pub(crate) const STEP_MAX: usize = 160;
pub(crate) const STEPS_MAX: usize = 5;
/// Longest working shown before an answer.
pub(crate) const WORK_MAX: usize = 1500;
/// Longest problem a second opinion may name.
pub(crate) const PROBLEM_MAX: usize = 300;
/// Longest tool input.
pub(crate) const INPUT_MAX: usize = 400;
const TOOL_TOKENS: u32 = 160;
/// Tokens for a plan, an answer, a second opinion.
const PLAN_TOKENS: u32 = 300;
const ANSWER_TOKENS: u32 = 1200;
const OPINION_TOKENS: u32 = 200;
/// One Python check.
pub(crate) const CHECK_LIMIT: Duration = Duration::from_secs(10);
/// What lets Qwen think, and what ends its thinking.
pub(crate) const THINK_OPEN: &str = "<think>\n";
pub(crate) const THINK_CLOSE: &str = "</think>";
/// Most attempts Auto may raise a run to.
const AUTO_MAX_ATTEMPTS: u32 = 3;

/// Different ways in, one per attempt, so attempts don't repeat each other.
const APPROACHES: &[(&str, &str)] = &[
    ("Working out an answer", "Follow the plan step by step."),
    (
        "Trying another way",
        "Solve it a different way from before: for example work backwards from what is asked, or test each possible answer against every condition.",
    ),
    (
        "Trying a third way",
        "Start again from scratch: first estimate roughly what the answer should be, then work it out exactly and compare with the estimate.",
    ),
];

/// One answer the run arrived at.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub answer: String,
    pub confidence: String,
    /// Some(true) when Python agreed, Some(false) when its last check failed.
    pub verified: Option<bool>,
    /// The model said it can't establish an answer.
    pub gave_up: bool,
}

/// What the model answered, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub moved: String,
    pub work: String,
    pub answer: String,
    pub confidence: String,
    pub check: String,
}

/// The harness's working memory: a small state record it keeps itself and
/// gives to each new attempt instead of the whole history.
#[derive(Clone, Debug, Default)]
pub(crate) struct Memory {
    pub objective: String,
    pub known: Vec<String>,
    pub established: Vec<String>,
    pub unresolved: Vec<String>,
    pub next: String,
}

impl Memory {
    pub fn render(&self) -> String {
        let list = |items: &[String]| {
            if items.is_empty() {
                " (none yet)".to_string()
            } else {
                items.iter().map(|i| format!("\n- {i}")).collect()
            }
        };
        format!(
            "OBJECTIVE: {}\nKNOWN:{}\nESTABLISHED:{}\nUNRESOLVED:{}\nNEXT: {}",
            self.objective,
            list(&self.known),
            list(&self.established),
            list(&self.unresolved),
            self.next
        )
    }
}

pub(crate) struct Run {
    pub thinker: Arc<dyn Thinker>,
    pub python: Option<Arc<dyn PythonHost>>,
    pub checks_folder: PathBuf,
    pub settings: ReasonerSettings,
    pub stop: Arc<AtomicBool>,
    pub recorder: Recorder,
    /// Scripted runs keep to the scripted answers' order: Careful, no
    /// thinking, no second opinion.
    pub scripted: bool,
    pub facts: Arc<dyn Facts>,
}

/// How a run ended.
pub(crate) struct Ending {
    pub answer: String,
    pub outcome: ReasonerOutcome,
    pub explanation: String,
    pub attempts: u32,
}

enum Stop {
    Stopped,
    Failed(String),
}

impl From<AiError> for Stop {
    fn from(err: AiError) -> Self {
        Stop::Failed(err.to_string())
    }
}

fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    // cut: headlines and quoted text, ending with an ellipsis
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

fn first_line(text: &str, max: usize) -> String {
    cut(
        text.lines().find(|l| !l.trim().is_empty()).unwrap_or(""),
        max,
    )
}

impl Run {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Asks the model, streaming its text to the screen. `prefix` replaces
    /// the empty thinking block the answer normally starts after.
    fn ask(
        &self,
        messages: Vec<ChatMessage>,
        grammar: Option<&str>,
        prefix: Option<&str>,
        max_tokens: u32,
    ) -> Result<String, Stop> {
        if self.stopped() {
            return Err(Stop::Stopped);
        }
        let recorder = self.recorder.clone();
        let stop = Arc::clone(&self.stop);
        // Thinking ends at its closing tag: the answer comes in its own
        // turn, with a grammar.
        let ended = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&ended);
        let thinking = prefix == Some(THINK_OPEN);
        let out = Arc::new(
            Collect::new()
                .listen(move |so_far| {
                    recorder.live(so_far);
                    if thinking && so_far.contains(THINK_CLOSE) {
                        seen.store(true, Ordering::SeqCst);
                    }
                })
                .stop_when(move || stop.load(Ordering::SeqCst) || ended.load(Ordering::SeqCst)),
        );
        let request = ChatRequest {
            model: None,
            messages,
            max_tokens,
            temperature: 0.0,
        };
        self.recorder.model_call();
        let result = self.thinker.generate(
            request,
            grammar,
            prefix,
            Arc::clone(&out) as Arc<dyn TextOut>,
        );
        let text = out.text();
        self.recorder
            .add_tokens(text.chars().count() as u64 / 4 + 1);
        self.recorder.live("");
        if self.stopped() {
            return Err(Stop::Stopped);
        }
        result?;
        Ok(text)
    }

    pub fn go(&self, question: &str) -> Ending {
        match self.steps(question) {
            Ok(ending) => ending,
            Err(Stop::Stopped) => {
                self.recorder.stop_running_step();
                Ending {
                    answer: String::new(),
                    outcome: ReasonerOutcome::Stopped,
                    explanation: "You stopped it.".into(),
                    attempts: 0,
                }
            }
            Err(Stop::Failed(reason)) => {
                self.recorder.fail_running_step(&reason);
                Ending {
                    answer: String::new(),
                    outcome: ReasonerOutcome::Failed,
                    explanation: reason,
                    attempts: 0,
                }
            }
        }
    }

    fn steps(&self, question: &str) -> Result<Ending, Stop> {
        let settings = &self.settings;
        // 1. Read the question: kind and effort, by rules (no model time).
        let step = self
            .recorder
            .begin(ReasonerStepKind::Read, "Reading the question");
        let mut read = triage(question, settings);
        if self.scripted {
            read.effort = ReasonerEffort::Careful;
            read.why = "the Scripted model's answers are written for Careful".into();
        }
        let auto = settings.effort == ReasonerEffort::Auto && !self.scripted;
        self.recorder.set_triage(read.kind, read.effort, &read.why);
        self.recorder.finish(
            step,
            ReasonerStepState::Done,
            Some(&format!(
                "This looks like {}. {} effort: {}",
                read.kind.name(),
                effort_name(read.effort),
                read.why
            )),
            &format!(
                "Kind: {}. Effort: {} ({}).",
                read.kind.name(),
                effort_name(read.effort),
                read.why
            ),
        );
        let mut budget = Budget::for_effort(read.effort, settings);
        if self.scripted {
            budget.second_opinion = false;
        }
        let python = if budget.check {
            self.python.clone()
        } else {
            None
        };
        let mode = if python.is_some() {
            read.kind.check()
        } else {
            CheckMode::None
        };

        // 2. The task contract.
        let terms = if settings.task_contract {
            let text = contract(read.kind, mode != CheckMode::None);
            let step = self.recorder.begin(
                ReasonerStepKind::Contract,
                "Setting out what a good answer needs",
            );
            self.recorder
                .finish(step, ReasonerStepState::Done, None, &text);
            Some(format!("Task contract:\n{text}"))
        } else {
            None
        };

        let mut memory = Memory {
            objective: cut(question, 240),
            known: vec![format!("Task type: {}", read.kind.name())],
            next: "Make a plan.".into(),
            ..Memory::default()
        };
        let use_memory = settings.working_memory;
        self.show_memory(use_memory, &memory);
        let mut calculation: Option<String> = None;

        // 2b. A tool: what the phone knows, or a calculator, instead of a
        // guess.
        let mut tool_used: Option<String> = None;
        let mut terms = terms;
        // Scripted runs always choose a tool: their answers start with one.
        let wants_tools = (settings.use_tools || self.scripted)
            && !matches!(
                read.kind,
                ReasonerTaskKind::Code | ReasonerTaskKind::Instructions
            );
        if wants_tools {
            if let Some((name, input, result)) =
                self.use_tool(question, terms.as_deref(), read.kind)?
            {
                memory.known.push(format!(
                    "From the {name} tool: {}",
                    result.text.replace('\n', "; ")
                ));
                if result.ok {
                    let facts = format!(
                        "Facts from the phone's {name} tool (use these exactly; don't guess or recompute them):\n{}",
                        result.text
                    );
                    terms = Some(match terms {
                        Some(t) => format!("{t}\n\n{facts}"),
                        None => facts,
                    });
                    tool_used = Some(name.clone());
                    if name == "calculate" {
                        calculation = Some(input);
                    }
                } else {
                    let note = format!(
                        "The {name} tool couldn't answer: {}. If the answer depends on it, say you can't establish it.",
                        result.text
                    );
                    terms = Some(match terms {
                        Some(t) => format!("{t}\n\n{note}"),
                        None => note,
                    });
                }
                self.show_memory(use_memory, &memory);
            }
        }

        // 3. A plan.
        let mut plan: Vec<String> = Vec::new();
        if budget.plan {
            let step = self
                .recorder
                .begin(ReasonerStepKind::Plan, "Planning the steps");
            let text = self.ask(
                plan_messages(question, terms.as_deref()),
                Some(&plan_grammar()),
                None,
                PLAN_TOKENS,
            )?;
            match parse_plan(&text) {
                Ok(steps) => {
                    let detail = steps
                        .iter()
                        .enumerate()
                        .map(|(i, s)| format!("{}. {s}", i + 1))
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.recorder.finish(
                        step,
                        ReasonerStepState::Done,
                        Some(&format!("Planned {} steps", steps.len())),
                        &detail,
                    );
                    memory.known.push(format!("Plan: {}", steps.join(" / ")));
                    plan = steps;
                }
                Err(reason) => {
                    self.recorder.finish(
                        step,
                        ReasonerStepState::Failed,
                        Some("The plan didn't make sense, so going without one"),
                        &reason,
                    );
                }
            }
        }

        // 4. Attempts, each checked and fixed.
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut attempts = budget.attempts;
        let mut attempt = 0;
        let mut raised = false;
        while attempt < attempts {
            let (title, approach) = APPROACHES[(attempt as usize).min(APPROACHES.len() - 1)];
            memory.next = approach.to_string();
            self.show_memory(use_memory, &memory);
            let earlier = (use_memory && attempt > 0).then(|| memory.render());
            let candidate = self.attempt(
                question,
                terms.as_deref(),
                &plan,
                earlier,
                attempt,
                title,
                approach,
                mode,
                python.as_ref(),
                budget.fixes,
                calculation.as_deref(),
                &mut memory,
            )?;
            attempt += 1;
            let verified = candidate.verified == Some(true);
            candidates.push(candidate);
            self.show_memory(use_memory, &memory);
            if verified {
                break;
            }
            // Two attempts that agree, where nothing can be checked, are
            // enough.
            if mode == CheckMode::None && agreement(&candidates).1 >= 2 {
                break;
            }
            // Auto raises the effort when the check failed, the model gave
            // up, or it wasn't sure: more attempts, other approaches.
            let last = candidates.last().expect("just pushed");
            let doubtful = last.verified == Some(false) || last.gave_up || last.confidence == "low";
            if auto && !raised && attempt >= attempts && doubtful {
                raised = true;
                attempts = AUTO_MAX_ATTEMPTS;
                budget.fixes = budget.fixes.max(1);
                budget.second_opinion = settings.second_opinion;
                let why = if last.verified == Some(false) {
                    "the check failed"
                } else if last.gave_up {
                    "it couldn't establish an answer"
                } else {
                    "it wasn't confident"
                };
                let step = self.recorder.begin(
                    ReasonerStepKind::Escalate,
                    &format!("Raising the effort because {why}"),
                );
                self.recorder.set_triage(
                    read.kind,
                    ReasonerEffort::Thorough,
                    &format!("raised: {why}"),
                );
                self.recorder.finish(
                    step,
                    ReasonerStepState::Done,
                    None,
                    &format!("Up to {AUTO_MAX_ATTEMPTS} attempts in all, each a different way in."),
                );
            }
        }

        // 5. A second opinion on an answer Python couldn't confirm.
        let best = choose(&candidates);
        if budget.second_opinion && !candidates.iter().any(|c| c.verified == Some(true)) {
            if let Some(best) = best.clone() {
                if !best.gave_up {
                    if let Some(revised) = self.second_opinion(
                        question,
                        terms.as_deref(),
                        &best,
                        mode,
                        python.as_ref(),
                        &mut memory,
                    )? {
                        // An answer the reviewer showed wrong no longer
                        // counts towards agreement.
                        if !same_answer(&revised.answer, &best.answer) {
                            candidates.retain(|c| !same_answer(&c.answer, &best.answer));
                        }
                        candidates.push(revised);
                    }
                    self.show_memory(use_memory, &memory);
                }
            }
        }

        // 6. Choose.
        let step = self
            .recorder
            .begin(ReasonerStepKind::Decide, "Choosing the answer");
        let ending = decide(&candidates, mode, tool_used.as_deref());
        self.recorder.finish(
            step,
            ReasonerStepState::Done,
            Some(&ending.explanation),
            &format!(
                "{} attempt(s), {} answer(s) considered.",
                attempt,
                candidates.len()
            ),
        );
        Ok(Ending {
            attempts: attempt,
            ..ending
        })
    }

    /// Asks the model which tool the question needs, nudges it once when
    /// it picks none for something only the phone knows, and runs the tool.
    fn use_tool(
        &self,
        question: &str,
        terms: Option<&str>,
        kind: ReasonerTaskKind,
    ) -> Result<Option<(String, String, ToolResult)>, Stop> {
        let hint = suggested(question);
        let step = self.recorder.begin(
            ReasonerStepKind::Tool,
            "Deciding whether a tool knows better",
        );
        let mut messages = tool_messages(question, terms, hint);
        let text = self.ask(messages.clone(), Some(&tool_grammar()), None, TOOL_TOKENS)?;
        let mut choice = parse_tool(&text);
        let phone_fact = matches!(hint, Some("clock" | "sun" | "location"));
        if matches!(&choice, Ok((name, _)) if name == "none") && phone_fact {
            // Only the phone knows this: say so once, and let it choose
            // again.
            messages.push(ChatMessage::assistant(text.trim().to_string()));
            messages.push(ChatMessage::user(format!(
                "This question is about now or here, which you can't know. The phone can: use the {} tool.",
                hint.unwrap_or("clock")
            )));
            let again = self.ask(messages, Some(&tool_grammar()), None, TOOL_TOKENS)?;
            choice = parse_tool(&again);
        }
        let (name, input) = match choice {
            Ok(c) => c,
            Err(reason) => {
                self.recorder.finish(
                    step,
                    ReasonerStepState::Failed,
                    Some("The tool choice couldn't be read, so going without one"),
                    &reason,
                );
                return Ok(None);
            }
        };
        if name == "none" {
            let title = if kind == ReasonerTaskKind::Phone {
                "It chose no tool, though the phone knows this"
            } else {
                "No tool needed"
            };
            self.recorder
                .finish(step, ReasonerStepState::Done, Some(title), "");
            return Ok(None);
        }
        self.recorder.finish(
            step,
            ReasonerStepState::Done,
            Some(&format!("It chose the {name} tool")),
            &input,
        );
        let step = self
            .recorder
            .begin(ReasonerStepKind::Tool, tool_title(&name));
        let result = run_tool(
            &name,
            &input,
            self.facts.as_ref(),
            self.python.as_ref(),
            &self.checks_folder,
        );
        if self.stopped() {
            return Err(Stop::Stopped);
        }
        let headline = if result.ok {
            format!("The phone says: {}", headline_fact(&name, &result.text))
        } else {
            format!(
                "The {name} tool couldn't answer: {}",
                first_line(&result.text, 100)
            )
        };
        self.recorder.finish(
            step,
            if result.ok {
                ReasonerStepState::Passed
            } else {
                ReasonerStepState::Failed
            },
            Some(&headline),
            format!("{input}\n\n{}", result.text).trim(),
        );
        Ok(Some((name, input, result)))
    }

    fn show_memory(&self, on: bool, memory: &Memory) {
        if on {
            self.recorder.memory(Some(memory.render()));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn attempt(
        &self,
        question: &str,
        terms: Option<&str>,
        plan: &[String],
        earlier: Option<String>,
        index: u32,
        title: &str,
        approach: &str,
        mode: CheckMode,
        python: Option<&Arc<dyn PythonHost>>,
        fixes: u32,
        calculation: Option<&str>,
        memory: &mut Memory,
    ) -> Result<Candidate, Stop> {
        let mut messages = answer_messages(question, terms, plan, approach, earlier, mode);
        let mut answer = self.answer_turn(&messages, title, false)?;
        let mut verified = None;
        let mut fix = 0;
        loop {
            let Some(current) = answer.clone() else {
                return Ok(Candidate {
                    answer: String::new(),
                    confidence: "low".into(),
                    verified: None,
                    gave_up: true,
                });
            };
            if current.moved == "cannot_solve" {
                memory.unresolved.push(format!(
                    "Attempt {} couldn't establish an answer: {}",
                    index + 1,
                    first_line(&current.work, 140)
                ));
                return Ok(Candidate {
                    answer: current.answer,
                    confidence: "low".into(),
                    verified: None,
                    gave_up: true,
                });
            }
            let Some(python) = python.filter(|_| mode != CheckMode::None) else {
                memory.established.push(format!(
                    "Attempt {} answered: {} (not checkable in Python)",
                    index + 1,
                    first_line(&current.answer, 80)
                ));
                return Ok(Candidate {
                    answer: current.answer,
                    confidence: current.confidence,
                    verified,
                    gave_up: false,
                });
            };
            let step = self
                .recorder
                .begin(ReasonerStepKind::Check, check_title(mode));
            // No check written, but the calculator ran: its calculation
            // checks the answer.
            let check = match (current.check.trim().is_empty(), calculation, mode) {
                (true, Some(calc), CheckMode::Compare) => calculator_code(calc),
                _ => current.check.clone(),
            };
            let verdict = check_answer(
                python,
                &self.checks_folder,
                mode,
                &current.answer,
                &check,
                CHECK_LIMIT,
            );
            if self.stopped() {
                return Err(Stop::Stopped);
            }
            match verdict {
                Verdict::Passed(what) => {
                    self.recorder.finish(
                        step,
                        ReasonerStepState::Passed,
                        Some(&what),
                        &current.check,
                    );
                    memory.established.push(format!(
                        "Attempt {}: {} ({})",
                        index + 1,
                        first_line(&current.answer, 80),
                        what.to_lowercase()
                    ));
                    return Ok(Candidate {
                        answer: current.answer,
                        confidence: current.confidence,
                        verified: Some(true),
                        gave_up: false,
                    });
                }
                Verdict::NotChecked(why) => {
                    self.recorder.finish(
                        step,
                        ReasonerStepState::Skipped,
                        Some(&format!("Not checked: {why}")),
                        "",
                    );
                    return Ok(Candidate {
                        answer: current.answer,
                        confidence: current.confidence,
                        verified,
                        gave_up: false,
                    });
                }
                Verdict::Failed(why) => {
                    self.recorder.finish(
                        step,
                        ReasonerStepState::Failed,
                        Some(&format!("The check failed: {}", first_line(&why, 120))),
                        &format!("{why}\n\nCheck:\n{}", current.check),
                    );
                    memory.unresolved.push(format!(
                        "Attempt {} said {}: {}",
                        index + 1,
                        first_line(&current.answer, 60),
                        first_line(&why, 140)
                    ));
                    verified = Some(false);
                    if fix >= fixes {
                        return Ok(Candidate {
                            answer: current.answer,
                            confidence: current.confidence,
                            verified,
                            gave_up: false,
                        });
                    }
                    fix += 1;
                    messages.push(ChatMessage::assistant(answer_json(&current)));
                    messages.push(ChatMessage::user(format!(
                        "{why}\n\nDecide what to do: fix the answer or the check (move \"answer\"), try a different approach (move \"new_approach\"), or say you can't establish it (move \"cannot_solve\")."
                    )));
                    answer = self.answer_turn(&messages, "Fixing what the check found", true)?;
                }
            }
        }
    }

    /// One answering turn, thinking first when it's switched on. `None`
    /// when the answer couldn't be read.
    fn answer_turn(
        &self,
        messages: &[ChatMessage],
        title: &str,
        any_move: bool,
    ) -> Result<Option<Answer>, Stop> {
        let mut prefix = None;
        if self.settings.thinking && !self.scripted {
            let step = self
                .recorder
                .begin(ReasonerStepKind::Think, "Thinking it over");
            let text = self.ask(
                messages.to_vec(),
                None,
                Some(THINK_OPEN),
                self.settings.thinking_tokens,
            )?;
            let thought = text
                .split(THINK_CLOSE)
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            let finished = text.contains(THINK_CLOSE);
            self.recorder.finish(
                step,
                ReasonerStepState::Done,
                Some(if finished {
                    "Finished thinking"
                } else {
                    "Thought for as long as allowed"
                }),
                &thought,
            );
            prefix = Some(format!("<think>\n{thought}\n</think>\n\n"));
        }
        let kind = if any_move {
            ReasonerStepKind::Fix
        } else {
            ReasonerStepKind::Answer
        };
        let step = self.recorder.begin(kind, title);
        let text = self.ask(
            messages.to_vec(),
            Some(&answer_grammar(any_move)),
            prefix.as_deref(),
            ANSWER_TOKENS,
        )?;
        match parse_answer(&text) {
            Ok(answer) => {
                let headline = match answer.moved.as_str() {
                    "cannot_solve" => "It can't establish an answer".to_string(),
                    "new_approach" => {
                        format!("Tried a new approach: {}", first_line(&answer.answer, 80))
                    }
                    _ => format!("Answer: {}", first_line(&answer.answer, 80)),
                };
                self.recorder.finish(
                    step,
                    ReasonerStepState::Done,
                    Some(&headline),
                    &format!("{}\n\nConfidence: {}", answer.work, answer.confidence),
                );
                Ok(Some(answer))
            }
            Err(reason) => {
                self.recorder.finish(
                    step,
                    ReasonerStepState::Failed,
                    Some("The answer couldn't be read"),
                    &format!("{reason}\n\n{}", cut(&text, 600)),
                );
                Ok(None)
            }
        }
    }

    fn second_opinion(
        &self,
        question: &str,
        terms: Option<&str>,
        best: &Candidate,
        mode: CheckMode,
        python: Option<&Arc<dyn PythonHost>>,
        memory: &mut Memory,
    ) -> Result<Option<Candidate>, Stop> {
        let step = self.recorder.begin(
            ReasonerStepKind::SecondOpinion,
            "Asking for a second opinion",
        );
        let text = self.ask(
            opinion_messages(question, &best.answer),
            Some(&opinion_grammar()),
            None,
            OPINION_TOKENS,
        )?;
        let Ok((found, problem)) = parse_opinion(&text) else {
            self.recorder.finish(
                step,
                ReasonerStepState::Failed,
                Some("The second opinion couldn't be read"),
                &cut(&text, 400),
            );
            return Ok(None);
        };
        if !found {
            self.recorder.finish(
                step,
                ReasonerStepState::Done,
                Some("The second opinion found no mistake"),
                "",
            );
            return Ok(None);
        }
        self.recorder.finish(
            step,
            ReasonerStepState::Done,
            Some(&format!("It suggests: {}", first_line(&problem, 120))),
            &problem,
        );
        memory
            .unresolved
            .push(format!("Second opinion: {}", first_line(&problem, 140)));
        memory.next = "Decide whether the criticism is right.".into();
        let mut messages = answer_messages(
            question,
            terms,
            &[],
            "Follow your earlier answer unless the criticism shows it is wrong.",
            None,
            mode,
        );
        messages.push(ChatMessage::assistant(format!(
            "{{\"move\": \"answer\", \"work\": \"\", \"answer\": {}, \"confidence\": \"{}\", \"check\": \"\"}}",
            serde_json::to_string(&best.answer).unwrap_or_default(),
            best.confidence
        )));
        messages.push(ChatMessage::user(format!(
            "A reviewer suggests this might be wrong: {problem}\nDecide whether the criticism is valid. If it is, correct the answer; if not, keep your answer and say why in \"work\"."
        )));
        let Some(revised) = self.answer_turn(&messages, "Weighing the criticism", true)? else {
            return Ok(None);
        };
        let changed = !same_answer(&revised.answer, &best.answer);
        memory.established.push(if changed {
            format!(
                "After the second opinion the answer changed to {}",
                first_line(&revised.answer, 60)
            )
        } else {
            "After the second opinion the answer stayed the same".into()
        });
        let mut candidate = Candidate {
            answer: revised.answer.clone(),
            confidence: revised.confidence.clone(),
            verified: None,
            gave_up: revised.moved == "cannot_solve",
        };
        if changed && !candidate.gave_up {
            if let Some(python) = python.filter(|_| mode != CheckMode::None) {
                let step = self
                    .recorder
                    .begin(ReasonerStepKind::Check, check_title(mode));
                match check_answer(
                    python,
                    &self.checks_folder,
                    mode,
                    &revised.answer,
                    &revised.check,
                    CHECK_LIMIT,
                ) {
                    Verdict::Passed(what) => {
                        candidate.verified = Some(true);
                        self.recorder.finish(
                            step,
                            ReasonerStepState::Passed,
                            Some(&what),
                            &revised.check,
                        );
                    }
                    Verdict::Failed(why) => {
                        candidate.verified = Some(false);
                        self.recorder.finish(
                            step,
                            ReasonerStepState::Failed,
                            Some(&format!("The check failed: {}", first_line(&why, 120))),
                            &why,
                        );
                    }
                    Verdict::NotChecked(why) => {
                        self.recorder.finish(
                            step,
                            ReasonerStepState::Skipped,
                            Some(&format!("Not checked: {why}")),
                            "",
                        );
                    }
                }
            }
        }
        Ok(Some(candidate))
    }
}

fn tool_title(name: &str) -> &'static str {
    match name {
        "calculate" => "Calculating in Python",
        "clock" => "Reading the phone's clock",
        "sun" => "Working out sunrise and sunset here",
        "location" => "Finding where the phone is",
        _ => "Using a tool",
    }
}

/// The one line of a tool's facts worth saying aloud.
fn headline_fact(name: &str, text: &str) -> String {
    let pick = |key: &str| {
        text.lines()
            .find(|l| l.starts_with(key))
            .map(str::to_string)
    };
    let line = match name {
        "sun" => pick("sunset").or_else(|| text.lines().nth(1).map(str::to_string)),
        "clock" => pick("time:")
            .zip(pick("date:"))
            .map(|(t, d)| format!("{t}, {d}")),
        "calculate" => pick("result"),
        _ => None,
    };
    first_line(&line.unwrap_or_else(|| text.to_string()), 100)
}

/// A calculator input as a script that prints its result.
pub(crate) fn calculator_code(input: &str) -> String {
    if input.contains("print") {
        format!("from math import *\n{input}")
    } else {
        format!("from math import *\nprint({})", input.trim())
    }
}

fn effort_name(effort: ReasonerEffort) -> &'static str {
    match effort {
        ReasonerEffort::Auto => "Auto",
        ReasonerEffort::Quick => "Quick",
        ReasonerEffort::Careful => "Careful",
        ReasonerEffort::Thorough => "Thorough",
    }
}

fn check_title(mode: CheckMode) -> &'static str {
    match mode {
        CheckMode::Compare => "Checking the result in Python",
        CheckMode::Tests => "Running the tests in Python",
        CheckMode::Constraints => "Checking the rules in Python",
        CheckMode::None => "Checking",
    }
}

/// The most common answer among the candidates that didn't give up, and
/// how many share it.
pub(crate) fn agreement(candidates: &[Candidate]) -> (Option<String>, usize) {
    let answers: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| !c.gave_up && !c.answer.trim().is_empty())
        .collect();
    let mut best: (Option<String>, usize) = (None, 0);
    for a in &answers {
        let n = answers
            .iter()
            .filter(|b| same_answer(&a.answer, &b.answer))
            .count();
        if n > best.1 {
            best = (Some(a.answer.clone()), n);
        }
    }
    best
}

/// The best candidate so far: the last one Python agreed with, else the
/// most agreed, else the last one that didn't give up.
pub(crate) fn choose(candidates: &[Candidate]) -> Option<Candidate> {
    if let Some(c) = candidates.iter().rev().find(|c| c.verified == Some(true)) {
        return Some(c.clone());
    }
    let (answer, n) = agreement(candidates);
    if n >= 2 {
        let answer = answer.expect("agreed");
        return candidates
            .iter()
            .rev()
            .find(|c| same_answer(&c.answer, &answer))
            .cloned();
    }
    candidates
        .iter()
        .rev()
        .find(|c| !c.gave_up)
        .cloned()
        .or_else(|| candidates.last().cloned())
}

/// The final answer and how sure the run is, in words.
pub(crate) fn decide(candidates: &[Candidate], mode: CheckMode, tool: Option<&str>) -> Ending {
    let none = Ending {
        answer: String::new(),
        outcome: ReasonerOutcome::Unsure,
        explanation: "No answer could be established.".into(),
        attempts: 0,
    };
    let Some(best) = choose(candidates) else {
        return none;
    };
    if best.gave_up {
        return Ending {
            answer: best.answer,
            explanation: "It couldn't establish an answer and said so rather than guess.".into(),
            ..none
        };
    }
    if best.verified == Some(true) {
        return Ending {
            answer: best.answer,
            outcome: ReasonerOutcome::Checked,
            explanation: "Checked in Python.".into(),
            attempts: 0,
        };
    }
    if let Some(tool @ ("clock" | "sun" | "location")) = tool {
        if best.verified != Some(false) {
            return Ending {
                answer: best.answer,
                outcome: ReasonerOutcome::FromPhone,
                explanation: format!(
                    "From the phone's {}, not guessed.",
                    match tool {
                        "clock" => "clock and time zone",
                        "sun" => "location and date (sunrise and sunset worked out on the phone)",
                        _ => "location",
                    }
                ),
                attempts: 0,
            };
        }
    }
    let (_, agreeing) = agreement(candidates);
    let tried = candidates.iter().filter(|c| !c.gave_up).count();
    if agreeing >= 2 && candidates.iter().all(|c| c.verified != Some(false)) {
        return Ending {
            answer: best.answer,
            outcome: ReasonerOutcome::Agreed,
            explanation: format!(
                "{agreeing} of {tried} attempts agree; nothing could check it in Python."
            ),
            attempts: 0,
        };
    }
    if best.verified == Some(false) || best.confidence == "low" {
        return Ending {
            answer: best.answer,
            outcome: ReasonerOutcome::Unsure,
            explanation: if best.verified == Some(false) {
                "Its best answer still fails its own check, so treat it as a guess.".into()
            } else {
                "It wasn't confident, so treat it as a guess.".into()
            },
            attempts: 0,
        };
    }
    Ending {
        answer: best.answer,
        outcome: ReasonerOutcome::Unchecked,
        explanation: if mode == CheckMode::None {
            "Not something Python can check; one answer.".into()
        } else {
            "Not checked.".into()
        },
        attempts: 0,
    }
}

// ---- Prompts, grammars and parsing ----

const SYSTEM: &str = "You are a careful problem solver. Answer with exactly one JSON object in the shape shown. Put your reasoning in \"work\" briefly, then the final answer in \"answer\".";

fn plan_messages(question: &str, terms: Option<&str>) -> Vec<ChatMessage> {
    let mut user = format!("Question:\n{question}\n");
    if let Some(terms) = terms {
        user += &format!("\n{terms}\n");
    }
    user += &format!(
        "\nDon't answer yet. Write a short plan: 1 to {STEPS_MAX} steps, each one short sentence, that would solve it.\nShape: {{\"steps\": [\"...\", \"...\"]}}"
    );
    vec![ChatMessage::system(SYSTEM), ChatMessage::user(user)]
}

fn answer_messages(
    question: &str,
    terms: Option<&str>,
    plan: &[String],
    approach: &str,
    memory: Option<String>,
    mode: CheckMode,
) -> Vec<ChatMessage> {
    let mut user = format!("Question:\n{question}\n");
    if let Some(terms) = terms {
        user += &format!("\n{terms}\n");
    }
    if !plan.is_empty() {
        user += "\nPlan:\n";
        for (i, step) in plan.iter().enumerate() {
            user += &format!("{}. {step}\n", i + 1);
        }
    }
    if let Some(memory) = memory {
        user += &format!("\nWhat has happened so far:\n{memory}\n");
    }
    user += &format!("\n{approach}\n");
    let check = match mode {
        CheckMode::Compare => "\"check\": Python that works the result out again from the question's numbers and prints only the result.",
        CheckMode::Tests => "\"answer\": the complete Python code. \"check\": assert statements that test it.",
        CheckMode::Constraints => "\"check\": Python asserts about the variable answer (your text) for each countable rule.",
        CheckMode::None => "\"check\": leave it empty.",
    };
    user += &format!(
        "{check}\n\"confidence\": high, medium or low.\nShape: {{\"move\": \"answer\", \"work\": \"...\", \"answer\": \"...\", \"confidence\": \"high\", \"check\": \"...\"}}"
    );
    vec![ChatMessage::system(SYSTEM), ChatMessage::user(user)]
}

fn tool_messages(question: &str, terms: Option<&str>, hint: Option<&str>) -> Vec<ChatMessage> {
    let mut user = format!("Question:\n{question}\n");
    if let Some(terms) = terms {
        user += &format!("\n{terms}\n");
    }
    user += "\nDon't answer yet. A small model guesses times, dates, places and arithmetic badly; the phone knows them exactly. Choose the one tool that would give the facts this question needs, or none:\n";
    for (name, what) in TOOLS {
        user += &format!("- {name}: {what}\n");
    }
    if let Some(hint) = hint {
        user += &format!("(The question's words suggest: {hint}.)\n");
    }
    user += "Shape: {\"tool\": \"calculate\", \"input\": \"2340 * 17.5 / 100\"} or {\"tool\": \"none\", \"input\": \"\"}";
    vec![ChatMessage::system(SYSTEM_TOOLS), ChatMessage::user(user)]
}

const SYSTEM_TOOLS: &str = "You decide which tool a question needs before anyone answers it. Answer with exactly one JSON object.";

pub(crate) fn tool_grammar() -> String {
    let names: Vec<String> = TOOLS
        .iter()
        .map(|(n, _)| format!("\"\\\"{n}\\\"\""))
        .collect();
    let mut text =
        String::from("root ::= \"{\\\"tool\\\": \" tool \", \\\"input\\\": \" input \"}\"\n");
    text += &format!("tool ::= {}\n", names.join(" | "));
    text += &format!("input ::= \"\\\"\" char{{0,{INPUT_MAX}}} \"\\\"\"\n");
    text + &rules()
}

pub(crate) fn parse_tool(text: &str) -> Result<(String, String), String> {
    let value = json(text)?;
    let name = value["tool"].as_str().ok_or("No \"tool\".")?.to_string();
    if !TOOLS.iter().any(|(n, _)| *n == name) {
        return Err(format!("There is no tool called {name}."));
    }
    let input = value["input"].as_str().unwrap_or("").trim().to_string();
    if name == "calculate" && input.is_empty() {
        return Err("The calculator was chosen with nothing to calculate.".into());
    }
    Ok((name, input))
}

fn opinion_messages(question: &str, answer: &str) -> Vec<ChatMessage> {
    vec![
        ChatMessage::system("You review one answer. Do one small job: find the single most likely mistake in it (a wrong assumption, a slip in a calculation, a requirement it misses). If there is none, say so. Answer with one JSON object."),
        ChatMessage::user(format!(
            "Question:\n{question}\n\nProposed answer:\n{answer}\n\nShape: {{\"found\": true, \"problem\": \"...\"}} or {{\"found\": false, \"problem\": \"\"}}"
        )),
    ]
}

/// The JSON rules every grammar here shares.
fn rules() -> String {
    let mut text = String::from("string ::= \"\\\"\" char* \"\\\"\"\n");
    text += "char ::= [^\"\\\\\\x00-\\x1F] | \"\\\\\" ([\"\\\\/bfnrt] | \"u\" [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F])\n";
    text
}

pub(crate) fn plan_grammar() -> String {
    let more = STEPS_MAX - 1;
    let mut text =
        format!("root ::= \"{{\\\"steps\\\": [\" step (\", \" step){{0,{more}}} \"]}}\"\n");
    text += &format!("step ::= \"\\\"\" char{{1,{STEP_MAX}}} \"\\\"\"\n");
    text + &rules()
}

pub(crate) fn answer_grammar(any_move: bool) -> String {
    let moves = if any_move {
        "\"\\\"answer\\\"\" | \"\\\"new_approach\\\"\" | \"\\\"cannot_solve\\\"\""
    } else {
        "\"\\\"answer\\\"\" | \"\\\"cannot_solve\\\"\""
    };
    let mut text = String::from(
        "root ::= \"{\\\"move\\\": \" move \", \\\"work\\\": \" work \", \\\"answer\\\": \" string \", \\\"confidence\\\": \" conf \", \\\"check\\\": \" string \"}\"\n",
    );
    text += &format!("move ::= {moves}\n");
    text += &format!("work ::= \"\\\"\" char{{0,{WORK_MAX}}} \"\\\"\"\n");
    text += "conf ::= \"\\\"high\\\"\" | \"\\\"medium\\\"\" | \"\\\"low\\\"\"\n";
    text + &rules()
}

pub(crate) fn opinion_grammar() -> String {
    let mut text = String::from(
        "root ::= \"{\\\"found\\\": \" (\"true\" | \"false\") \", \\\"problem\\\": \" problem \"}\"\n",
    );
    text += &format!("problem ::= \"\\\"\" char{{0,{PROBLEM_MAX}}} \"\\\"\"\n");
    text + &rules()
}

fn json(text: &str) -> Result<Value, String> {
    let text = text.trim();
    // Without a grammar (the laptop's server, a test), take the object out
    // of whatever surrounds it.
    let start = text
        .find('{')
        .ok_or("There is no JSON object in the answer.")?;
    let end = text.rfind('}').ok_or("The JSON object isn't closed.")?;
    serde_json::from_str(&text[start..=end])
        .map_err(|e| format!("The answer isn't valid JSON: {e}"))
}

pub(crate) fn parse_plan(text: &str) -> Result<Vec<String>, String> {
    let value = json(text)?;
    let steps: Vec<String> = value["steps"]
        .as_array()
        .ok_or("The plan has no \"steps\" list.")?
        .iter()
        .filter_map(|s| s.as_str())
        .map(|s| cut(s, STEP_MAX))
        .filter(|s| !s.is_empty())
        .take(STEPS_MAX)
        .collect();
    if steps.is_empty() {
        return Err("The plan has no steps.".into());
    }
    Ok(steps)
}

pub(crate) fn parse_answer(text: &str) -> Result<Answer, String> {
    let value = json(text)?;
    let field = |name: &str| value[name].as_str().unwrap_or("").to_string();
    let moved = match field("move").as_str() {
        "" => "answer".to_string(),
        m @ ("answer" | "new_approach" | "cannot_solve") => m.to_string(),
        other => return Err(format!("Unknown move \"{other}\".")),
    };
    let answer = field("answer");
    if answer.trim().is_empty() && moved != "cannot_solve" {
        return Err("The answer is empty.".into());
    }
    let confidence = match field("confidence").as_str() {
        c @ ("high" | "medium" | "low") => c.to_string(),
        _ => "medium".to_string(),
    };
    Ok(Answer {
        moved,
        work: field("work"),
        answer,
        confidence,
        check: field("check"),
    })
}

pub(crate) fn parse_opinion(text: &str) -> Result<(bool, String), String> {
    let value = json(text)?;
    let found = value["found"].as_bool().ok_or("No \"found\".")?;
    let problem = value["problem"].as_str().unwrap_or("").trim().to_string();
    Ok((found && !problem.is_empty(), problem))
}

fn answer_json(answer: &Answer) -> String {
    let s = |t: &str| serde_json::to_string(t).unwrap_or_else(|_| "\"\"".into());
    format!(
        "{{\"move\": {}, \"work\": {}, \"answer\": {}, \"confidence\": {}, \"check\": {}}}",
        s(&answer.moved),
        s(&answer.work),
        s(&answer.answer),
        s(&answer.confidence),
        s(&answer.check)
    )
}
