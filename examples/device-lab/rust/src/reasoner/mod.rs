//! Think It Through: a small local model made more useful by the work
//! around it, not by new weights (examples/device-lab/docs/think-it-through.md).
//!
//! A question goes through steps the harness owns: read it (its kind and
//! how much effort it gets), set out a short task contract, plan, answer
//! (thinking first when that's on), check the answer in Python, fix it when
//! the check fails, try other approaches when it's still doubtful, ask for
//! a second opinion, and choose. Every step is shown while it runs, with a
//! sentence the phone can say aloud. Each technique has its own switch, so
//! runs with and without it can be compared; the 1060 lab's capability
//! study measures the same techniques on the laptop.
//!
//! Rust owns the steps and the verdicts; Swift supplies the model
//! ([`ReasonerModel`], llama.cpp with Bonsai) and Python (the harness's
//! [`PythonHost`]).

mod check;
mod run;
mod samples;
mod settings;
#[cfg(test)]
mod tests;
mod tools;
mod triage;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use forge_runtime::{lock, logging, now_ms};
use forge_services::ai::{AiError, ChatRequest, ModelInfo, TextOut};

use crate::harness::python_lab::PythonHost;
use crate::native::ai::{AiModelError, AiModelInfo, AiRequest, TextSink};

pub use settings::{ReasonerEffort, ReasonerSettings};
pub use triage::ReasonerTaskKind;

use check::{check_answer, same_answer, Verdict};
use samples::Expected;

/// A model Think It Through can drive, implemented by the host (iOS:
/// llama.cpp's `LlamaCppModel`). `grammar` is a GBNF grammar the answer
/// must follow. `answer_prefix` is what the model's turn starts with in
/// place of the empty thinking block: `"<think>\n"` lets it think; a closed
/// block with text in it hands it the thinking it did before. Rust calls
/// `generate` from a thread of its own, one request at a time.
#[uniffi::export(with_foreign)]
#[async_trait::async_trait]
pub trait ReasonerModel: Send + Sync {
    fn describe(&self) -> AiModelInfo;
    async fn generate(
        &self,
        request: AiRequest,
        grammar: Option<String>,
        answer_prefix: Option<String>,
        sink: Arc<TextSink>,
    ) -> Result<(), AiModelError>;
}

/// [`ReasonerModel`] as Rust calls it, so tests can use a scripted model.
pub(crate) trait Thinker: Send + Sync {
    fn describe(&self) -> ModelInfo;
    fn generate(
        &self,
        request: ChatRequest,
        grammar: Option<&str>,
        prefix: Option<&str>,
        out: Arc<dyn TextOut>,
    ) -> Result<(), AiError>;
}

struct HostThinker(Arc<dyn ReasonerModel>);

impl Thinker for HostThinker {
    fn describe(&self) -> ModelInfo {
        self.0.describe().into()
    }

    fn generate(
        &self,
        request: ChatRequest,
        grammar: Option<&str>,
        prefix: Option<&str>,
        out: Arc<dyn TextOut>,
    ) -> Result<(), AiError> {
        forge_runtime::block_on(self.0.generate(
            request.into(),
            grammar.map(str::to_string),
            prefix.map(str::to_string),
            TextSink::new(out),
        ))
        .map_err(AiError::from)
    }
}

/// The Scripted model: a sample's known answers, a little slowly so the
/// screen (and the voice) can follow. `{fact:KEY}` in an answer becomes
/// the value of the `KEY: value` line a tool put in the request, so a
/// scripted answer can carry the phone's real sunset.
pub(crate) struct ScriptThinker {
    answers: Mutex<std::collections::VecDeque<String>>,
}

pub const SCRIPTED_MODEL_ID: &str = "scripted";

impl ScriptThinker {
    pub(crate) fn new(answers: Vec<String>) -> Self {
        Self {
            answers: Mutex::new(answers.into()),
        }
    }
}

/// `{fact:KEY}` replaced from the request's `KEY: value` lines.
fn fill_facts(answer: &str, request: &ChatRequest) -> String {
    let mut out = answer.to_string();
    while let Some(start) = out.find("{fact:") {
        let Some(len) = out[start..].find('}') else {
            break;
        };
        let key = out[start + 6..start + len].to_string();
        let value = request
            .messages
            .iter()
            .flat_map(|m| m.content.lines())
            .find_map(|l| l.strip_prefix(&format!("{key}: ")))
            .unwrap_or("(no such fact)")
            .to_string();
        out.replace_range(start..start + len + 1, &value);
    }
    out
}

impl Thinker for ScriptThinker {
    fn describe(&self) -> ModelInfo {
        ModelInfo {
            id: SCRIPTED_MODEL_ID.into(),
            name: "Scripted".into(),
            available: true,
            unavailable_reason: None,
            context_tokens: 8_192,
        }
    }

    fn generate(
        &self,
        request: ChatRequest,
        _grammar: Option<&str>,
        _prefix: Option<&str>,
        out: Arc<dyn TextOut>,
    ) -> Result<(), AiError> {
        let answer = lock(&self.answers).pop_front().ok_or(AiError::Engine {
            reason: "The Scripted model has no more answers.".into(),
        })?;
        if !cfg!(test) {
            std::thread::sleep(Duration::from_millis(300));
        }
        out.push(&fill_facts(&answer, &request));
        Ok(())
    }
}

/// What a step does.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasonerStepKind {
    Read,
    Contract,
    Plan,
    Think,
    Answer,
    Check,
    Fix,
    /// Choosing a tool, or running it.
    Tool,
    Escalate,
    SecondOpinion,
    Decide,
}

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasonerStepState {
    Running,
    Done,
    /// A check that passed.
    Passed,
    /// A check that failed, or a step whose answer couldn't be read.
    Failed,
    /// A check that couldn't run.
    Skipped,
    Stopped,
}

/// One step, as the screen shows it.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ReasonerStep {
    pub index: u32,
    pub kind: ReasonerStepKind,
    pub state: ReasonerStepState,
    /// One sentence: what it is doing while it runs, what it found when
    /// done. The phone says it aloud when narration is on.
    pub title: String,
    /// The plan, the working, the check's code and output.
    pub detail: String,
    pub started_at_ms: i64,
    pub duration_ms: u64,
}

/// How sure the final answer is, in the harness's terms.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasonerOutcome {
    /// Python agreed with it.
    Checked,
    /// Facts from the phone (its clock, its location, the sun worked out
    /// from them), not the model's guess.
    FromPhone,
    /// Several attempts agreed; nothing could check it.
    Agreed,
    /// One answer, not checkable.
    Unchecked,
    /// The checks failed, it wasn't confident, or it said it couldn't
    /// establish an answer.
    Unsure,
    Stopped,
    Failed,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ReasonerResult {
    pub answer: String,
    pub outcome: ReasonerOutcome,
    pub explanation: String,
    pub attempts: u32,
    pub model_calls: u32,
    /// Estimated tokens the model wrote (about 4 characters each).
    pub tokens: u64,
    pub total_ms: u64,
    /// For a sample: whether the answer is right.
    pub matches_expected: Option<bool>,
}

/// One finished run, for comparing settings.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ReasonerRunRecord {
    pub question: String,
    pub model_name: String,
    pub settings: String,
    pub effort: Option<ReasonerEffort>,
    pub outcome: ReasonerOutcome,
    pub model_calls: u32,
    pub tokens: u64,
    pub total_ms: u64,
    pub matches_expected: Option<bool>,
}

/// A sample question.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ReasonerSample {
    pub id: String,
    pub title: String,
    pub question: String,
}

/// Everything on the Think It Through screen.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ReasonerSnapshot {
    pub running: bool,
    pub question: String,
    pub model_name: String,
    pub kind: Option<ReasonerTaskKind>,
    pub effort: Option<ReasonerEffort>,
    pub effort_why: String,
    /// What it is doing now, in one sentence.
    pub status_line: String,
    pub steps: Vec<ReasonerStep>,
    /// The model's text as it writes it.
    pub live_text: String,
    /// The working memory record, when that's on.
    pub memory: Option<String>,
    pub result: Option<ReasonerResult>,
    /// Finished runs, newest first.
    pub history: Vec<ReasonerRunRecord>,
    pub settings: ReasonerSettings,
    /// Whether Python is here to check answers.
    pub has_python: bool,
}

#[derive(uniffi::Error, thiserror::Error, Clone, Debug, PartialEq, Eq)]
pub enum ReasonerError {
    #[error("It is still working on a question. Stop it first.")]
    Busy,
    #[error("Write a question first.")]
    EmptyQuestion,
    #[error("There is no sample called {id}.")]
    UnknownSample { id: String },
    #[error("The settings couldn't be saved: {reason}")]
    Settings { reason: String },
}

/// Runs kept for comparison.
pub const HISTORY_LIMIT: usize = 20;

#[derive(Default)]
struct State {
    running: bool,
    question: String,
    model_name: String,
    kind: Option<ReasonerTaskKind>,
    effort: Option<ReasonerEffort>,
    effort_why: String,
    steps: Vec<ReasonerStep>,
    step_started: Option<Instant>,
    live_text: String,
    memory: Option<String>,
    result: Option<ReasonerResult>,
    history: Vec<ReasonerRunRecord>,
    model_calls: u32,
    tokens: u64,
}

/// Writes a run's progress where the snapshot reads it.
#[derive(Clone)]
pub(crate) struct Recorder(Arc<Mutex<State>>);

impl Recorder {
    pub fn begin(&self, kind: ReasonerStepKind, title: &str) -> usize {
        let mut state = lock(&self.0);
        let index = state.steps.len();
        state.steps.push(ReasonerStep {
            index: index as u32,
            kind,
            state: ReasonerStepState::Running,
            title: title.to_string(),
            detail: String::new(),
            started_at_ms: now_ms(),
            duration_ms: 0,
        });
        state.step_started = Some(Instant::now());
        index
    }

    /// Ends step `index`; `title` replaces what it was doing with what it
    /// found.
    pub fn finish(
        &self,
        index: usize,
        outcome: ReasonerStepState,
        title: Option<&str>,
        detail: &str,
    ) {
        let mut state = lock(&self.0);
        let elapsed = state
            .step_started
            .map(|s| s.elapsed().as_millis() as u64)
            .unwrap_or(0);
        if let Some(step) = state.steps.get_mut(index) {
            step.state = outcome;
            if let Some(title) = title {
                step.title = title.to_string();
            }
            step.detail = detail.to_string();
            step.duration_ms = elapsed;
        }
    }

    fn end_running(&self, outcome: ReasonerStepState, detail: Option<&str>) {
        let mut state = lock(&self.0);
        let elapsed = state
            .step_started
            .map(|s| s.elapsed().as_millis() as u64)
            .unwrap_or(0);
        if let Some(step) = state
            .steps
            .iter_mut()
            .rev()
            .find(|s| s.state == ReasonerStepState::Running)
        {
            step.state = outcome;
            step.duration_ms = elapsed;
            if let Some(detail) = detail {
                step.detail = detail.to_string();
            }
        }
    }

    pub fn stop_running_step(&self) {
        self.end_running(ReasonerStepState::Stopped, None);
    }

    pub fn fail_running_step(&self, reason: &str) {
        self.end_running(ReasonerStepState::Failed, Some(reason));
    }

    pub fn live(&self, text: &str) {
        let mut state = lock(&self.0);
        state.live_text.clear();
        state.live_text.push_str(text);
    }

    pub fn memory(&self, text: Option<String>) {
        lock(&self.0).memory = text;
    }

    pub fn set_triage(&self, kind: ReasonerTaskKind, effort: ReasonerEffort, why: &str) {
        let mut state = lock(&self.0);
        state.kind = Some(kind);
        state.effort = Some(effort);
        state.effort_why = why.to_string();
    }

    pub fn model_call(&self) {
        lock(&self.0).model_calls += 1;
    }

    pub fn add_tokens(&self, tokens: u64) {
        lock(&self.0).tokens += tokens;
    }
}

/// Think It Through, for the screen.
#[derive(uniffi::Object)]
pub struct BonsaiReasoner {
    python: Option<Arc<dyn PythonHost>>,
    folder: PathBuf,
    state: Arc<Mutex<State>>,
    settings: Mutex<ReasonerSettings>,
    stop: Arc<AtomicBool>,
    /// The phone's time zone, from the host before each run.
    zone: Mutex<(i32, String)>,
    /// Tests put fixed facts here.
    #[cfg(test)]
    facts: Mutex<Option<Arc<dyn tools::Facts>>>,
}

fn status_line(state: &State) -> String {
    if let Some(step) = state
        .steps
        .iter()
        .rev()
        .find(|s| s.state == ReasonerStepState::Running)
    {
        return format!("{}…", step.title);
    }
    match &state.result {
        Some(result) => match result.outcome {
            ReasonerOutcome::Stopped => "Stopped.".into(),
            ReasonerOutcome::Failed => format!("It failed: {}", result.explanation),
            _ => format!("Done. {}", result.explanation),
        },
        None if state.running => "Starting…".into(),
        None => "Ask a question, or try a sample.".into(),
    }
}

#[uniffi::export]
impl BonsaiReasoner {
    /// `python` checks answers when there is one; `folder` keeps the
    /// settings and is where checks run.
    #[uniffi::constructor]
    pub fn new(python: Option<Arc<dyn PythonHost>>, folder: String) -> Arc<Self> {
        let folder = PathBuf::from(folder);
        let settings = ReasonerSettings::load(&folder.join("settings.json"));
        Arc::new(Self {
            python,
            folder,
            state: Arc::new(Mutex::new(State::default())),
            settings: Mutex::new(settings),
            stop: Arc::new(AtomicBool::new(false)),
            zone: Mutex::new((0, "UTC".into())),
            #[cfg(test)]
            facts: Mutex::new(None),
        })
    }

    /// The phone's time zone now: minutes east of UTC and its name. The
    /// host sets it before each run, so the clock and sun tools give local
    /// times.
    pub fn set_time_zone(&self, utc_offset_minutes: i32, name: String) {
        *lock(&self.zone) = (utc_offset_minutes, name);
    }

    pub fn samples(&self) -> Vec<ReasonerSample> {
        samples::all()
            .into_iter()
            .map(|s| ReasonerSample {
                id: s.id.into(),
                title: s.title.into(),
                question: s.question.into(),
            })
            .collect()
    }

    pub fn settings(&self) -> ReasonerSettings {
        lock(&self.settings).clone()
    }

    /// Changes the switches (not while a question runs: that run keeps the
    /// ones it started with) and keeps them for next time.
    pub fn set_settings(&self, settings: ReasonerSettings) -> Result<(), ReasonerError> {
        let settings = settings.clamped();
        settings
            .save(&self.folder.join("settings.json"))
            .map_err(|e| ReasonerError::Settings {
                reason: e.to_string(),
            })?;
        *lock(&self.settings) = settings;
        Ok(())
    }

    pub fn snapshot(&self) -> ReasonerSnapshot {
        let state = lock(&self.state);
        ReasonerSnapshot {
            running: state.running,
            question: state.question.clone(),
            model_name: state.model_name.clone(),
            kind: state.kind,
            effort: state.effort,
            effort_why: state.effort_why.clone(),
            status_line: status_line(&state),
            steps: state.steps.clone(),
            live_text: state.live_text.clone(),
            memory: state.memory.clone(),
            result: state.result.clone(),
            history: state.history.clone(),
            settings: lock(&self.settings).clone(),
            has_python: self.python.is_some(),
        }
    }

    /// Works on the person's own question.
    pub fn start(
        &self,
        model: Arc<dyn ReasonerModel>,
        question: String,
    ) -> Result<(), ReasonerError> {
        let question = question.trim().to_string();
        if question.is_empty() {
            return Err(ReasonerError::EmptyQuestion);
        }
        self.begin(Arc::new(HostThinker(model)), question, None, false)
    }

    /// Works on a sample with the model, and says whether it got it right.
    pub fn start_sample(
        &self,
        model: Arc<dyn ReasonerModel>,
        id: String,
    ) -> Result<(), ReasonerError> {
        let sample = samples::find(&id).ok_or(ReasonerError::UnknownSample { id })?;
        self.begin(
            Arc::new(HostThinker(model)),
            sample.question.into(),
            Some(sample.expected),
            false,
        )
    }

    /// Replays a sample's known answers, with no model: proves the steps,
    /// the Python checks and the voice on the phone.
    pub fn start_scripted(&self, id: String) -> Result<(), ReasonerError> {
        let sample = samples::find(&id).ok_or(ReasonerError::UnknownSample { id })?;
        self.begin(
            Arc::new(ScriptThinker::new(sample.scripted)),
            sample.question.into(),
            Some(sample.expected),
            true,
        )
    }

    /// Stops the model at its next token, or the Python check.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(python) = &self.python {
            python.interrupt();
        }
    }

    /// The run as text, to copy.
    pub fn transcript(&self) -> String {
        let state = lock(&self.state);
        let mut text = format!(
            "Question: {}\nModel: {}\n",
            state.question, state.model_name
        );
        for step in &state.steps {
            text += &format!(
                "\n{}. {} [{:?}, {:.1} s]\n",
                step.index + 1,
                step.title,
                step.state,
                step.duration_ms as f64 / 1000.0
            );
            if !step.detail.is_empty() {
                text += &format!("{}\n", step.detail);
            }
        }
        if let Some(memory) = &state.memory {
            text += &format!("\nWorking memory:\n{memory}\n");
        }
        if let Some(result) = &state.result {
            text += &format!(
                "\nAnswer ({:?}): {}\n{}\n{} model calls, about {} tokens, {:.1} s\n",
                result.outcome,
                result.answer,
                result.explanation,
                result.model_calls,
                result.tokens,
                result.total_ms as f64 / 1000.0
            );
            if let Some(right) = result.matches_expected {
                text += if right {
                    "Right (matches the sample's answer)\n"
                } else {
                    "Wrong (doesn't match the sample's answer)\n"
                };
            }
        }
        text
    }
}

impl BonsaiReasoner {
    #[cfg(test)]
    pub(crate) fn use_facts(&self, facts: Arc<dyn tools::Facts>) {
        *lock(&self.facts) = Some(facts);
    }

    fn facts(&self) -> Arc<dyn tools::Facts> {
        #[cfg(test)]
        if let Some(facts) = lock(&self.facts).clone() {
            return facts;
        }
        let (utc_offset_minutes, time_zone) = lock(&self.zone).clone();
        Arc::new(tools::PhoneFacts {
            utc_offset_minutes,
            time_zone,
        })
    }

    fn begin(
        &self,
        thinker: Arc<dyn Thinker>,
        question: String,
        expected: Option<Expected>,
        scripted: bool,
    ) -> Result<(), ReasonerError> {
        let settings = lock(&self.settings).clone();
        let model_name = thinker.describe().name;
        {
            let mut state = lock(&self.state);
            if state.running {
                return Err(ReasonerError::Busy);
            }
            let history = std::mem::take(&mut state.history);
            *state = State {
                running: true,
                question: question.clone(),
                model_name: model_name.clone(),
                history,
                ..State::default()
            };
        }
        self.stop.store(false, Ordering::SeqCst);
        logging::info!(target: "reasoner", "run started ({})", settings.label());
        let facts = self.facts();
        let run = run::Run {
            facts: Arc::clone(&facts),
            thinker,
            python: self.python.clone(),
            checks_folder: self.folder.join("checks"),
            settings: settings.clone(),
            stop: Arc::clone(&self.stop),
            recorder: Recorder(Arc::clone(&self.state)),
            scripted,
        };
        let state = Arc::clone(&self.state);
        let python = self.python.clone();
        let checks = self.folder.join("checks");
        std::thread::spawn(move || {
            let started = Instant::now();
            let ending = run.go(&question);
            let matches_expected = match (&expected, ending.answer.trim().is_empty()) {
                (Some(expected), false) => judge(
                    expected,
                    &ending.answer,
                    python.as_ref(),
                    &checks,
                    facts.as_ref(),
                ),
                (Some(_), true) => Some(false),
                (None, _) => None,
            };
            let mut state = lock(&state);
            let result = ReasonerResult {
                answer: ending.answer,
                outcome: ending.outcome,
                explanation: ending.explanation,
                attempts: ending.attempts,
                model_calls: state.model_calls,
                tokens: state.tokens,
                total_ms: started.elapsed().as_millis() as u64,
                matches_expected,
            };
            logging::info!(target: "reasoner", "run ended: {:?} in {} ms, {} model calls", result.outcome, result.total_ms, result.model_calls);
            let record = ReasonerRunRecord {
                // cut: the record's one-line label; the full question is in the run
                question: state.question.chars().take(80).collect(),
                model_name,
                settings: settings.label(),
                effort: state.effort,
                outcome: result.outcome,
                model_calls: result.model_calls,
                tokens: result.tokens,
                total_ms: result.total_ms,
                matches_expected,
            };
            state.history.insert(0, record);
            state.history.truncate(HISTORY_LIMIT);
            state.result = Some(result);
            state.live_text.clear();
            state.running = false;
        });
        Ok(())
    }
}

/// Whether a sample's answer is right: the harness's own judgement, not
/// the model's checks.
fn judge(
    expected: &Expected,
    answer: &str,
    python: Option<&Arc<dyn PythonHost>>,
    folder: &std::path::Path,
    facts: &dyn tools::Facts,
) -> Option<bool> {
    match expected {
        // The harness asks the tool itself and looks for its value (its
        // first word: "15:53", "Tuesday") in the answer.
        Expected::Fact(tool, key) => {
            let result = tools::run_tool(tool, "today", facts, python, folder);
            if !result.ok {
                return None;
            }
            let value = result
                .text
                .lines()
                .find_map(|l| l.strip_prefix(&format!("{key}: ")))?;
            let word = value.split_whitespace().next()?;
            Some(answer.to_lowercase().contains(&word.to_lowercase()))
        }
        Expected::Value(value) => Some(same_answer(answer, value)),
        Expected::Tests(mode, tests) => {
            let python = python?;
            match check_answer(python, folder, *mode, answer, tests, run::CHECK_LIMIT) {
                Verdict::Passed(_) => Some(true),
                Verdict::Failed(_) => Some(false),
                Verdict::NotChecked(_) => None,
            }
        }
    }
}
