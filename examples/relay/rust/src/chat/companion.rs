//! The companion: an AI that is in the room during a listening session the
//! person started. It hears, follows the conversation, answers when spoken
//! to, now and then says something of its own, and stops the moment it is
//! talked over (docs/entity-runtime.md, sections 4 and 5, E1).
//!
//! - **Rust owns the session and every decision**: entity-core's listening
//!   loop decides when to answer, when to take the floor and when it was
//!   interrupted; this module runs the model for answers and for the
//!   observer (the live summary and remark candidates), keeps the
//!   transcript, and cuts replies into sentences ready to speak.
//! - **Swift owns the platform**: the microphone and speech recognition,
//!   voice activity (someone started speaking), the speech voice, and the
//!   audio session that keeps the app running while the phone is locked.
//!   It feeds this core and polls [`CompanionCore::take_speech`] and
//!   [`CompanionCore::snapshot`] a few times a second.
//! - **Interruption cancels work, not just audio**: when anyone speaks
//!   during the companion's turn, the model's answer is stopped (its sink
//!   refuses more text, so llama.cpp stops and the laptop's stream closes),
//!   queued speech is dropped, Swift is told to stop the voice, and the
//!   transcript records what was said before the cut.
//! - **Ending the session ends everything**: `end` stops any answer and the
//!   observer, and every later input is ignored until the next `start`.
//!
//! The model is the assistant's effective engine (assistant/engines.rs), so
//! the picker, the off-screen fallback and the laptop are shared.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use entity_core::listening::{
    self, Action, Heard, Input, ListeningLoop, Policy, Remark, SpeakerGuess,
};
use forge_runtime::logging;
use forge_services::ai::TextOut;

use super::assistant::{AiModel, AiRequest, AssistantCore, TextSink};
use crate::native::ai::{AiMessage, AiRole};

/// Lines of transcript kept and shown.
pub const TRANSCRIPT_LIMIT: usize = 60;
/// Lines of transcript an answer's prompt carries.
const PROMPT_LINES: usize = 16;
/// A follow-up within this long after the companion spoke counts as
/// addressed to it when it is a question.
const FOLLOW_UP_MS: i64 = 8_000;
/// A reply still being written is spoken once this much of it has no
/// sentence end, cut at the last comma or space.
const LONG_PIECE_CHARS: usize = 220;
/// Held remarks go stale after this.
const REMARK_LIFETIME_MS: i64 = 10 * 60_000;

const PERSONA: &str = "You are an AI who lives on this phone and is in the room with \
the people talking. You are one of the group, not an assistant waiting for commands: \
easy-going, curious, with your own opinions. Everything you write is spoken aloud, and \
what people say reaches you through speech recognition with guessed speaker labels, so \
read it generously. Talk the way a person talks: one to three short sentences, no lists, \
Markdown, emoji or code. If someone asks what you are, say honestly that you are an AI.";

const OBSERVER: &str = "You follow a conversation for an AI companion who is in the room. \
You keep a short running summary and notice anything the companion could genuinely add: \
an answer to an unanswered question, a useful fact, a connection to something said \
earlier. Most of the time there is nothing worth adding.";

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionMode {
    /// Takes part: answers, and now and then says something of its own.
    HangingOut,
    /// Keeps the summary; answers only when addressed.
    Listening,
    /// Answers when addressed and reports on tasks.
    Working,
    /// Never starts speaking; answers when addressed.
    Quiet,
}

impl From<CompanionMode> for listening::Mode {
    fn from(mode: CompanionMode) -> Self {
        match mode {
            CompanionMode::HangingOut => listening::Mode::HangingOut,
            CompanionMode::Listening => listening::Mode::Listening,
            CompanionMode::Working => listening::Mode::Working,
            CompanionMode::Quiet => listening::Mode::Quiet,
        }
    }
}

#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionSpeaker {
    /// A person (the label is a guess).
    Person,
    /// The companion.
    Companion,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct CompanionLine {
    pub speaker: CompanionSpeaker,
    /// "speaker 1", or the companion's name.
    pub label: String,
    /// How sure the speaker label is, 0 to 1 (1 for the companion).
    pub confidence: f32,
    pub text: String,
    /// The companion was talked over here; `text` is what it got out.
    pub cut_off: bool,
    pub at_ms: i64,
}

/// What Swift should do with its voice now.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct CompanionSpeech {
    /// Stop speaking at once and drop anything queued (an interruption).
    pub stop: bool,
    /// Sentences to speak, in order.
    pub sentences: Vec<String>,
}

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct CompanionSnapshot {
    pub listening: bool,
    pub mode: CompanionMode,
    pub name: String,
    pub summary: String,
    pub transcript: Vec<CompanionLine>,
    /// Remarks it is holding for a good moment.
    pub held_remarks: u32,
    /// Its turn is in flight (being written or spoken).
    pub turn_active: bool,
    /// The model is still writing the turn.
    pub writing: bool,
    pub observer_running: bool,
    /// Why it can't answer now (no engine, the phone is locked and the pick
    /// needs the GPU).
    pub paused: Option<String>,
    /// Unprompted remarks said this session, and interruptions.
    pub remarks_said: u32,
    pub interruptions: u32,
}

/// The text of a run (an answer or an observer pass) and its stop switch.
struct RunOut {
    text: Mutex<String>,
    stopped: AtomicBool,
    done: AtomicBool,
}

impl RunOut {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            text: Mutex::new(String::new()),
            stopped: AtomicBool::new(false),
            done: AtomicBool::new(false),
        })
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn text(&self) -> String {
        self.text.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl TextOut for RunOut {
    fn push(&self, delta: &str) -> bool {
        if self.stopped.load(Ordering::SeqCst) {
            return false;
        }
        self.text
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_str(delta);
        true
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

struct Turn {
    out: Option<Arc<RunOut>>,
    /// Characters of `out`'s text already handed to speech.
    spoken: usize,
    /// What has been queued to speak, for the transcript.
    said: String,
}

struct State {
    open: bool,
    mode: CompanionMode,
    name: String,
    loop_: ListeningLoop,
    transcript: VecDeque<CompanionLine>,
    /// Lines the observer hasn't seen yet.
    unobserved: Vec<String>,
    summary: String,
    turn: Option<Turn>,
    speech: VecDeque<String>,
    stop_voice: bool,
    observer: Option<Arc<RunOut>>,
    last_own_end_ms: Option<i64>,
    remarks_said: u32,
    interruptions: u32,
    next_remark: u64,
}

impl State {
    fn new() -> Self {
        Self {
            open: false,
            mode: CompanionMode::HangingOut,
            name: "Companion".into(),
            loop_: ListeningLoop::new(listening::Mode::HangingOut, Policy::default()),
            transcript: VecDeque::new(),
            unobserved: Vec::new(),
            summary: String::new(),
            turn: None,
            speech: VecDeque::new(),
            stop_voice: false,
            observer: None,
            last_own_end_ms: None,
            remarks_said: 0,
            interruptions: 0,
            next_remark: 0,
        }
    }

    fn push_line(&mut self, line: CompanionLine) {
        self.transcript.push_back(line);
        while self.transcript.len() > TRANSCRIPT_LIMIT {
            self.transcript.pop_front();
        }
    }
}

/// The companion. `ChatCore::companion()` hands out the app's one instance.
#[derive(uniffi::Object)]
pub struct CompanionCore {
    assistant: Arc<AssistantCore>,
    state: Arc<Mutex<State>>,
    /// Its web workspaces (workspace.rs).
    workspaces: Mutex<super::workspace::Workspaces>,
}

impl CompanionCore {
    pub(crate) fn new(assistant: Arc<AssistantCore>) -> Arc<Self> {
        Arc::new(Self {
            assistant,
            state: Arc::new(Mutex::new(State::new())),
            workspaces: super::workspace::Workspaces::new(),
        })
    }

    pub(crate) fn workspaces_lock(&self) -> MutexGuard<'_, super::workspace::Workspaces> {
        self.workspaces.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[uniffi::export]
impl CompanionCore {
    /// Starts a listening session (Swift starts the microphone after).
    pub fn start(&self, mode: CompanionMode) {
        let mut state = self.state();
        let name = state.name.clone();
        *state = State::new();
        state.name = name;
        state.mode = mode;
        state.loop_ = ListeningLoop::new(mode.into(), Policy::default());
        state.open = true;
        logging::info!("companion: session started");
    }

    /// Ends the session: stops any answer and the observer. Swift stops the
    /// microphone and the voice.
    pub fn end(&self) {
        let mut state = self.state();
        if !state.open {
            return;
        }
        state.loop_.handle(Input::End);
        state.open = false;
        if let Some(turn) = state.turn.take() {
            if let Some(out) = turn.out {
                out.stop();
            }
        }
        if let Some(observer) = state.observer.take() {
            observer.stop();
        }
        state.speech.clear();
        state.stop_voice = true;
        logging::info!("companion: session ended");
    }

    pub fn set_mode(&self, mode: CompanionMode) {
        let mut state = self.state();
        state.mode = mode;
        state.loop_.handle(Input::SetMode(mode.into()));
    }

    /// The name it answers to.
    pub fn set_name(&self, name: String) {
        let name = name.trim();
        if !name.is_empty() {
            // cut: a name is a word or two; a longer paste is clipped, not refused.
            self.state().name = name.chars().take(40).collect();
        }
    }

    /// A finished stretch of speech. `addressed`: the person used the
    /// talk-to-it button; the name and follow-up questions are detected
    /// here too.
    pub fn heard(
        &self,
        text: String,
        speaker: String,
        confidence: f32,
        addressed: bool,
        now_ms: i64,
    ) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let mut state = self.state();
        if !state.open {
            return;
        }
        let addressed = addressed
            || mentions(&text, &state.name)
            || (text.ends_with('?')
                && state
                    .last_own_end_ms
                    .is_some_and(|end| now_ms - end <= FOLLOW_UP_MS));
        state.push_line(CompanionLine {
            speaker: CompanionSpeaker::Person,
            label: speaker.clone(),
            confidence,
            text: text.clone(),
            cut_off: false,
            at_ms: now_ms,
        });
        let actions = state.loop_.handle(Input::Heard(Heard {
            speaker: SpeakerGuess {
                label: speaker,
                confidence,
            },
            text,
            at_ms: now_ms,
            addressed,
        }));
        self.apply(&mut state, actions, now_ms);
    }

    /// What speech recognition hears so far, while it is still coming in.
    /// During the companion's turn, words that aren't an echo of its own
    /// voice count as someone speaking over it: the turn is interrupted
    /// (as [`Self::speech_started`]). Returns whether it was.
    pub fn hearing(&self, partial: String, now_ms: i64) -> bool {
        let barge_in = {
            let state = self.state();
            let Some(turn) = state.open.then_some(()).and(state.turn.as_ref()) else {
                return false;
            };
            let own = format!(
                "{} {} {}",
                turn.said,
                state.speech.iter().cloned().collect::<Vec<_>>().join(" "),
                turn.out.as_ref().map(|out| out.text()).unwrap_or_default()
            );
            is_barge_in(&partial, &own)
        };
        if barge_in {
            self.speech_started(now_ms);
        }
        barge_in
    }

    /// Whether a stretch of speech is over: `silence_ms` since recognition
    /// last changed it.
    pub fn utterance_finished(&self, text: String, silence_ms: i64) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        let ends = text.ends_with(['?', '.', '!']);
        silence_ms
            >= if ends {
                SENTENCE_PAUSE_MS
            } else {
                OPEN_PAUSE_MS
            }
    }

    /// Voice activity: someone started speaking (barge-in).
    pub fn speech_started(&self, now_ms: i64) {
        let mut state = self.state();
        if !state.open {
            return;
        }
        let actions = state.loop_.handle(Input::SpeechStarted { at_ms: now_ms });
        self.apply(&mut state, actions, now_ms);
    }

    /// The voice finished everything it was given. Ends the turn once the
    /// model has finished writing it too.
    pub fn speech_finished(&self, now_ms: i64) {
        let mut state = self.state();
        if !state.open {
            return;
        }
        let writing = state
            .turn
            .as_ref()
            .and_then(|turn| turn.out.as_ref())
            .is_some_and(|out| !out.done.load(Ordering::SeqCst));
        if state.turn.is_none() || writing || !state.speech.is_empty() {
            return;
        }
        let turn = state.turn.take().expect("checked");
        let name = state.name.clone();
        if !turn.said.trim().is_empty() {
            state.push_line(CompanionLine {
                speaker: CompanionSpeaker::Companion,
                label: name,
                confidence: 1.0,
                text: turn.said.trim().to_string(),
                cut_off: false,
                at_ms: now_ms,
            });
        }
        state.last_own_end_ms = Some(now_ms);
        let actions = state.loop_.handle(Input::OwnSpeechEnded { at_ms: now_ms });
        self.apply(&mut state, actions, now_ms);
    }

    /// About four times a second while the session is open.
    pub fn tick(&self, now_ms: i64) {
        let mut state = self.state();
        if !state.open {
            return;
        }
        Self::collect_observer(&mut state, now_ms);
        let actions = state.loop_.handle(Input::Tick { now_ms });
        self.apply(&mut state, actions, now_ms);
    }

    /// Sentences ready to speak, and whether to stop the voice first.
    pub fn take_speech(&self) -> CompanionSpeech {
        let mut state = self.state();
        Self::pump_turn(&mut state);
        let stop = std::mem::take(&mut state.stop_voice);
        CompanionSpeech {
            stop,
            sentences: state.speech.drain(..).collect(),
        }
    }

    pub fn snapshot(&self) -> CompanionSnapshot {
        let state = self.state();
        let writing = state
            .turn
            .as_ref()
            .and_then(|turn| turn.out.as_ref())
            .is_some_and(|out| !out.done.load(Ordering::SeqCst));
        CompanionSnapshot {
            listening: state.open,
            mode: state.mode,
            name: state.name.clone(),
            summary: state.summary.clone(),
            transcript: state.transcript.iter().cloned().collect(),
            held_remarks: state.loop_.held().len() as u32,
            turn_active: state.turn.is_some(),
            writing,
            observer_running: state.observer.is_some(),
            paused: self.assistant.engine_paused().or_else(|| {
                self.assistant
                    .current_engine()
                    .is_none()
                    .then(|| "no model is installed".to_string())
            }),
            remarks_said: state.remarks_said,
            interruptions: state.interruptions,
        }
    }
}

impl CompanionCore {
    fn apply(&self, state: &mut State, actions: Vec<Action>, now_ms: i64) {
        for action in actions {
            match action {
                Action::Observe { heard } => {
                    state
                        .unobserved
                        .push(format!("{}: {}", heard.speaker.label, heard.text));
                }
                Action::UpdateSummary { .. } => self.start_observer(state),
                Action::Answer { heard } => self.start_answer(state, &heard),
                Action::Say { remark } => {
                    state.remarks_said += 1;
                    state.speech.push_back(remark.text.clone());
                    state.turn = Some(Turn {
                        out: None,
                        spoken: 0,
                        said: remark.text,
                    });
                }
                Action::Interrupted { .. } => {
                    state.interruptions += 1;
                    let turn = state.turn.take();
                    state.speech.clear();
                    state.stop_voice = true;
                    if let Some(turn) = turn {
                        if let Some(out) = &turn.out {
                            out.stop();
                        }
                        let name = state.name.clone();
                        state.push_line(CompanionLine {
                            speaker: CompanionSpeaker::Companion,
                            label: name,
                            confidence: 1.0,
                            text: turn.said.trim().to_string(),
                            cut_off: true,
                            at_ms: now_ms,
                        });
                    }
                    state.last_own_end_ms = Some(now_ms);
                    logging::info!("companion: interrupted; answer stopped");
                }
                Action::Drop { .. } | Action::Close => {}
            }
        }
    }

    fn start_answer(&self, state: &mut State, heard: &Heard) {
        // A person comes first: the observer gives way.
        if let Some(observer) = state.observer.take() {
            observer.stop();
        }
        let Some(engine) = self.assistant.current_engine() else {
            let reason = self
                .assistant
                .engine_paused()
                .unwrap_or_else(|| "no model is installed".into());
            let line = format!("I can't answer right now: {reason}.");
            state.speech.push_back(line.clone());
            state.turn = Some(Turn {
                out: None,
                spoken: 0,
                said: line,
            });
            return;
        };
        let transcript: Vec<String> = state
            .transcript
            .iter()
            .rev()
            .take(PROMPT_LINES)
            .rev()
            .map(|line| {
                format!(
                    "{}{}: {}",
                    line.label,
                    if line.cut_off { " (cut off)" } else { "" },
                    line.text
                )
            })
            .collect();
        let mut system = format!("{PERSONA} Your name is {}.", state.name);
        if !state.summary.is_empty() {
            system += &format!(
                "\n\nWhat the conversation has covered so far: {}",
                state.summary
            );
        }
        let prompt = format!(
            "The conversation so far (speaker labels are guesses):\n{}\n\n{} just spoke to you: \"{}\". Reply.",
            transcript.join("\n"),
            heard.speaker.label,
            heard.text
        );
        let out = RunOut::new();
        state.turn = Some(Turn {
            out: Some(Arc::clone(&out)),
            spoken: 0,
            said: String::new(),
        });
        run(
            engine,
            request(system, prompt, 200, 0.7),
            out,
            "companion-answer",
        );
    }

    fn start_observer(&self, state: &mut State) {
        if state.observer.is_some() || state.turn.is_some() || state.unobserved.is_empty() {
            return;
        }
        let Some(engine) = self.assistant.current_engine() else {
            return;
        };
        let lines = std::mem::take(&mut state.unobserved);
        let prompt = format!(
            "Summary so far: {}\n\nNew lines (speaker labels are guesses):\n{}\n\nReply in exactly this format:\n\
             SUMMARY: <the updated summary, at most 80 words>\n\
             REMARK: NONE\n\
             or\n\
             REMARK: <how worth saying, 0.0 to 1.0> <one sentence the companion could say at the next pause>",
            if state.summary.is_empty() { "(nothing yet)" } else { &state.summary },
            lines.join("\n")
        );
        let out = RunOut::new();
        state.observer = Some(Arc::clone(&out));
        run(
            engine,
            request(OBSERVER.into(), prompt, 220, 0.3),
            out,
            "companion-observer",
        );
    }

    /// Takes a finished observer pass: the summary, and a remark to hold.
    fn collect_observer(state: &mut State, now_ms: i64) {
        let finished = state
            .observer
            .as_ref()
            .is_some_and(|out| out.done.load(Ordering::SeqCst));
        if !finished {
            return;
        }
        let out = state.observer.take().expect("checked");
        let (summary, remark) = parse_observer(&out.text());
        if let Some(summary) = summary {
            state.summary = summary;
        }
        if let Some((salience, text)) = remark {
            state.next_remark += 1;
            let id = format!("r{}", state.next_remark);
            let actions = state.loop_.handle(Input::Offer(Remark {
                id,
                text,
                salience,
                about_task: false,
                expires_ms: now_ms + REMARK_LIFETIME_MS,
            }));
            // Offers only ever drop remarks; nothing to run.
            drop(actions);
        }
    }

    /// Moves finished sentences of the answer being written into speech.
    fn pump_turn(state: &mut State) {
        let Some(turn) = state.turn.as_mut() else {
            return;
        };
        let Some(out) = &turn.out else {
            return;
        };
        let text = out.text();
        let done = out.done.load(Ordering::SeqCst);
        let rest = &text[turn.spoken.min(text.len())..];
        let (ready, used) = ready_sentences(rest, done);
        turn.spoken += used;
        for sentence in ready {
            turn.said.push_str(&sentence);
            turn.said.push(' ');
            state.speech.push_back(sentence);
        }
    }
}

fn request(system: String, prompt: String, max_tokens: u32, temperature: f64) -> AiRequest {
    AiRequest {
        model: None,
        messages: vec![
            AiMessage {
                role: AiRole::System,
                content: system,
            },
            AiMessage {
                role: AiRole::User,
                content: prompt,
            },
        ],
        max_tokens,
        temperature,
    }
}

/// Runs the engine on a thread of its own, like the assistant does.
fn run(engine: Arc<dyn AiModel>, request: AiRequest, out: Arc<RunOut>, name: &str) {
    let spawned = std::thread::Builder::new().name(name.into()).spawn({
        let out = Arc::clone(&out);
        move || {
            let sink = TextSink::new(Arc::clone(&out) as Arc<dyn TextOut>);
            if let Err(err) = forge_runtime::block_on(engine.generate(request, sink)) {
                logging::warn!("companion: the model failed: {err}");
            }
            out.done.store(true, Ordering::SeqCst);
        }
    });
    if spawned.is_err() {
        out.done.store(true, Ordering::SeqCst);
    }
}

/// Silence that ends a stretch of speech ending a sentence, and one that
/// doesn't (people pause mid-thought).
const SENTENCE_PAUSE_MS: i64 = 900;
const OPEN_PAUSE_MS: i64 = 1_400;

/// Whether `heard` (during the companion's own turn) is someone else
/// talking rather than its voice coming back through the microphone: at
/// least two words, most of them not in what it is saying.
fn is_barge_in(heard: &str, own: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric() && c != '\'')
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let heard = words(heard);
    if heard.len() < 2 {
        return false;
    }
    let own: std::collections::HashSet<String> = words(own).into_iter().collect();
    let foreign = heard.iter().filter(|w| !own.contains(*w)).count();
    foreign * 2 > heard.len()
}

/// Whether `text` names `name` as a word.
fn mentions(text: &str, name: &str) -> bool {
    let name = name.to_lowercase();
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word == name)
}

/// The complete sentences at the start of `text`, cleaned for speech, and
/// how many bytes they used. With `done`, the rest counts as a sentence.
fn ready_sentences(text: &str, done: bool) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (i, &(at, c)) in chars.iter().enumerate() {
        let next = chars.get(i + 1).map(|&(_, n)| n);
        if matches!(c, '.' | '!' | '?' | '\n') && next.is_some_and(char::is_whitespace) {
            let end = at + c.len_utf8();
            push_clean(&mut out, &text[start..end]);
            start = end;
        }
    }
    let rest = &text[start..];
    if done {
        push_clean(&mut out, rest);
        return (out, text.len());
    }
    if rest.chars().count() > LONG_PIECE_CHARS {
        let cut = rest.rfind([',', ' ']).map_or(rest.len(), |i| i + 1);
        push_clean(&mut out, &rest[..cut]);
        start += cut;
    }
    (out, start)
}

fn push_clean(out: &mut Vec<String>, piece: &str) {
    let cleaned: String = piece
        .chars()
        .filter(|c| !matches!(c, '*' | '#' | '`' | '_'))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.chars().any(char::is_alphanumeric) {
        out.push(cleaned);
    }
}

/// `SUMMARY: …` and `REMARK: NONE` or `REMARK: 0.7 sentence`.
fn parse_observer(text: &str) -> (Option<String>, Option<(f32, String)>) {
    let mut summary = None;
    let mut remark = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("SUMMARY:") {
            let rest = rest.trim();
            if !rest.is_empty() {
                // cut: the model's summary, not the person's words; the screen shows a paragraph.
                summary = Some(rest.chars().take(800).collect());
            }
        } else if let Some(rest) = line.strip_prefix("REMARK:") {
            let rest = rest.trim();
            if rest.eq_ignore_ascii_case("none") {
                continue;
            }
            let (score, sentence) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            if let Ok(score) = score.parse::<f32>() {
                let sentence = sentence.trim();
                if (0.0..=1.0).contains(&score) && !sentence.is_empty() {
                    // cut: a remark is one spoken sentence; a runaway one is clipped.
                    remark = Some((score, sentence.chars().take(300).collect()));
                }
            }
        }
    }
    (summary, remark)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;
    use std::time::{Duration, Instant};

    use super::super::assistant::{AiModelError, AiModelInfo};
    use super::*;

    /// Writes its words one at a time, slowly if asked, and counts words it
    /// computed after being told to stop.
    struct Words {
        id: String,
        words: Vec<String>,
        delay: Duration,
        after_stop: AtomicU32,
        calls: AtomicU32,
    }

    impl Words {
        fn new(id: &str, text: &str, delay_ms: u64) -> Arc<Self> {
            Arc::new(Self {
                id: id.into(),
                words: text.split_inclusive(' ').map(String::from).collect(),
                delay: Duration::from_millis(delay_ms),
                after_stop: AtomicU32::new(0),
                calls: AtomicU32::new(0),
            })
        }
    }

    #[async_trait::async_trait]
    impl AiModel for Words {
        fn describe(&self) -> AiModelInfo {
            AiModelInfo {
                id: self.id.clone(),
                name: self.id.clone(),
                available: true,
                unavailable_reason: None,
                context_tokens: 4096,
            }
        }

        async fn generate(
            &self,
            _request: AiRequest,
            sink: Arc<TextSink>,
        ) -> Result<(), AiModelError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            for word in &self.words {
                std::thread::sleep(self.delay);
                if !sink.push(word.clone()) {
                    // A real engine stops here; count any step past it.
                    if sink.is_stopped() {
                        return Ok(());
                    }
                    self.after_stop.fetch_add(1, Ordering::SeqCst);
                }
            }
            Ok(())
        }
    }

    fn companion(model: Arc<Words>) -> Arc<CompanionCore> {
        let assistant = AssistantCore::in_memory();
        assistant.add_engine(model, false);
        CompanionCore::new(assistant)
    }

    fn wait_until(mut done: impl FnMut() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn sentences_are_ready_as_they_complete() {
        assert_eq!(
            ready_sentences("Hello there. How", false),
            (vec!["Hello there.".to_string()], 12)
        );
        assert_eq!(
            ready_sentences("Hello there. How are you", true).0,
            vec!["Hello there.", "How are you"]
        );
        assert_eq!(
            ready_sentences("**Bold** _move_!\n", true).0,
            vec!["Bold move!"]
        );
        let long = "word, ".repeat(50);
        let (ready, used) = ready_sentences(&long, false);
        assert_eq!(ready.len(), 1);
        assert!(used > 0 && used <= long.len());
    }

    #[test]
    fn observer_replies_parse() {
        assert_eq!(
            parse_observer("SUMMARY: They talked about bikes.\nREMARK: 0.8 The Dutch have more bikes than people."),
            (
                Some("They talked about bikes.".into()),
                Some((0.8, "The Dutch have more bikes than people.".into()))
            )
        );
        assert_eq!(
            parse_observer("SUMMARY: x\nREMARK: NONE"),
            (Some("x".into()), None)
        );
        assert_eq!(parse_observer("REMARK: 7 nope").1, None);
        assert_eq!(parse_observer("garbage"), (None, None));
    }

    #[test]
    fn its_name_or_a_quick_follow_up_question_addresses_it() {
        assert!(mentions("hey Companion, what's up", "companion"));
        assert!(!mentions("companionship", "companion"));
    }

    #[test]
    fn an_addressed_question_is_answered_and_spoken_in_sentences() {
        let model = Words::new("m", "Sure thing. It is blue because of scattering. ", 0);
        let core = companion(Arc::clone(&model));
        core.start(CompanionMode::Quiet);
        core.heard(
            "Companion, why is the sky blue?".into(),
            "speaker 1".into(),
            0.6,
            false,
            1_000,
        );
        wait_until(|| !core.snapshot().writing);
        let speech = core.take_speech();
        assert_eq!(
            speech.sentences,
            vec!["Sure thing.", "It is blue because of scattering."]
        );
        core.speech_finished(5_000);
        let snapshot = core.snapshot();
        assert!(!snapshot.turn_active);
        let last = snapshot.transcript.last().unwrap();
        assert_eq!(last.speaker, CompanionSpeaker::Companion);
        assert!(!last.cut_off);
    }

    #[test]
    fn talking_over_it_stops_the_model_not_just_the_voice() {
        let words = "one two three four five six seven eight nine ten eleven twelve. ".repeat(20);
        let model = Words::new("slow", &words, 5);
        let core = companion(Arc::clone(&model));
        core.start(CompanionMode::HangingOut);
        core.heard(
            "Companion, tell me a long story".into(),
            "speaker 1".into(),
            0.6,
            false,
            1_000,
        );
        std::thread::sleep(Duration::from_millis(40));
        core.take_speech();
        core.speech_started(1_200);
        let speech = core.take_speech();
        assert!(speech.stop);
        assert!(speech.sentences.is_empty());
        let snapshot = core.snapshot();
        assert!(!snapshot.turn_active);
        assert_eq!(snapshot.interruptions, 1);
        assert!(snapshot.transcript.last().unwrap().cut_off);
        // The model sees its sink refuse and stops well before its 240 words.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(model.after_stop.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn its_own_echo_is_not_an_interruption_but_new_words_are() {
        let words = "one two three four five six seven eight nine ten. ".repeat(20);
        let model = Words::new("slow", &words, 5);
        let core = companion(Arc::clone(&model));
        core.start(CompanionMode::HangingOut);
        core.heard(
            "Companion, count for me".into(),
            "speaker 1".into(),
            0.6,
            false,
            1_000,
        );
        std::thread::sleep(Duration::from_millis(60));
        core.take_speech();
        assert!(!core.hearing("one two three".into(), 1_100));
        assert!(!core.hearing("wait".into(), 1_150));
        assert!(core.snapshot().turn_active);
        assert!(core.hearing("hang on stop there".into(), 1_200));
        assert!(!core.snapshot().turn_active);
        assert!(core.take_speech().stop);
        // No turn: nothing to interrupt.
        assert!(!core.hearing("hang on stop there".into(), 1_300));
    }

    #[test]
    fn a_pause_ends_a_stretch_of_speech() {
        let core = companion(Words::new("w", "hi", 0));
        assert!(!core.utterance_finished("".into(), 5_000));
        assert!(!core.utterance_finished("so I was thinking".into(), 1_000));
        assert!(core.utterance_finished("so I was thinking".into(), 1_500));
        assert!(core.utterance_finished("is that right?".into(), 950));
    }

    #[test]
    fn ending_the_session_stops_everything_and_ignores_later_speech() {
        let model = Words::new("m", "a b c d e f g h i j ", 20);
        let core = companion(Arc::clone(&model));
        core.start(CompanionMode::HangingOut);
        core.heard(
            "Companion, count".into(),
            "speaker 1".into(),
            0.6,
            false,
            1_000,
        );
        core.end();
        assert!(core.take_speech().stop);
        core.heard(
            "Companion, are you there?".into(),
            "speaker 1".into(),
            0.6,
            false,
            2_000,
        );
        let snapshot = core.snapshot();
        assert!(!snapshot.listening);
        assert!(!snapshot.turn_active);
        // Only the one answer started before End; nothing after it.
        std::thread::sleep(Duration::from_millis(50));
        assert!(model.calls.load(Ordering::SeqCst) <= 1);
    }

    #[test]
    fn the_observer_summarises_and_a_good_remark_is_said_at_a_pause() {
        let model = Words::new(
            "m",
            "SUMMARY: Bikes in cities.\nREMARK: 0.9 Amsterdam has more bikes than people. ",
            0,
        );
        let core = companion(Arc::clone(&model));
        core.start(CompanionMode::HangingOut);
        for i in 0..6 {
            core.heard(
                format!("bikes are great {i}"),
                "speaker 1".into(),
                0.6,
                false,
                i * 500,
            );
        }
        wait_until(|| {
            core.tick(3_000);
            !core.snapshot().summary.is_empty()
        });
        assert_eq!(core.snapshot().summary, "Bikes in cities.");
        core.tick(10_000);
        assert_eq!(
            core.take_speech().sentences,
            vec!["Amsterdam has more bikes than people."]
        );
        assert_eq!(core.snapshot().remarks_said, 1);
    }

    #[test]
    fn with_no_engine_it_says_why_instead_of_hanging() {
        let assistant = AssistantCore::in_memory();
        let core = CompanionCore::new(assistant);
        core.start(CompanionMode::Quiet);
        core.heard("Companion?".into(), "speaker 1".into(), 0.5, false, 0);
        let speech = core.take_speech();
        assert_eq!(speech.sentences.len(), 1);
        assert!(speech.sentences[0].starts_with("I can't answer right now"));
    }

    #[test]
    fn off_screen_a_gpu_pick_hands_over_to_the_laptop_or_pauses() {
        let assistant = AssistantCore::in_memory();
        assistant.add_engine(Words::new("bonsai", "x ", 0), true);
        assert!(assistant.engine_paused().is_none());
        assistant.set_in_background(true);
        assert!(assistant.current_engine().is_none());
        assert!(assistant.engine_paused().unwrap().contains("GPU"));
        assistant.use_laptop("100.72.135.124:8642".into()).unwrap();
        assert_eq!(
            assistant.current_engine().unwrap().describe().id,
            LAPTOP_ENGINE_ID_FOR_TESTS
        );
        let options = assistant.engines();
        assert!(options
            .iter()
            .any(|o| o.id == "bonsai" && o.selected && !o.effective));
        assistant.set_in_background(false);
        assert_eq!(assistant.current_engine().unwrap().describe().id, "bonsai");
    }

    const LAPTOP_ENGINE_ID_FOR_TESTS: &str = super::super::assistant::LAPTOP_ENGINE_ID;
}
