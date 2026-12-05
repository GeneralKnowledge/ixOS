//! Talk: a spoken conversation with one of AI Lab's models. You speak, the
//! phone turns it into text on the device, the model answers, and the
//! answer is read aloud as it arrives.
//!
//! Rust owns the conversation: the turns, what the model is told, how much
//! history fits its context, and which parts of a reply are ready to be
//! spoken. Swift does the listening (on-device speech recognition, with a
//! pause ending what you said) and the speaking (the phone's best installed
//! voice), and polls [`VoiceChat::snapshot`] and [`VoiceChat::take_speech`]
//! about ten times a second while the screen is open.
//!
//! Replies are spoken a sentence at a time while the model is still
//! writing, so the first words are heard about as soon as the first
//! sentence is complete, not after the whole answer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use forge_runtime::{lock, logging, now_ms};
use forge_services::ai::{text, AiError, ChatMessage, ChatRequest, LanguageModel, TextOut};

use crate::native::ai::{AiModel, AiModelInfo, HostModel};

/// What the model is told. Everything it writes is read aloud, so it is
/// asked to talk, not to format.
pub const VOICE_INSTRUCTIONS: &str = "You are having a spoken conversation. \
Everything you write is read aloud by a speech voice, and the other person's \
words reach you through speech recognition, so they may have small mistakes: \
read them generously. Answer the way a person talks: natural sentences, \
usually one to three, longer only when asked to explain something. Never use \
lists, headings, Markdown, emoji, tables or code. Write numbers and symbols \
the way they are said. When it helps the conversation, end with a short \
question.";

/// The longest reply, in tokens: about a minute of speech.
pub const REPLY_TOKENS: u32 = 300;
/// Past this many characters (about 25 seconds of speech) a reply is wrapped
/// up at the end of the sentence it is in: it finishes its point instead of
/// going on and on, or stopping mid-word.
pub const WRAP_UP_CHARS: usize = 420;
/// Turns kept on screen. Older ones also stop reaching the model.
pub const TURN_LIMIT: usize = 40;
/// A reply still being written is spoken once this much of it has no
/// sentence end, cut at the last comma or space, so a long sentence doesn't
/// hold the voice back.
const LONG_PIECE_CHARS: usize = 220;

/// Where a turn is.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceTurnState {
    /// The model is writing the reply.
    Answering,
    Done,
    /// Stopped by you (Stop, or speaking over it).
    Stopped,
    /// The model declined.
    Refused,
    Failed,
}

/// One exchange: what you said and what the model replied.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct VoiceTurn {
    pub id: u64,
    /// The model spoke up on its own; `heard` is empty.
    pub spontaneous: bool,
    /// What speech recognition heard.
    pub heard: String,
    /// The reply so far, as the model wrote it.
    pub reply: String,
    pub state: VoiceTurnState,
    /// Why it failed or was refused.
    pub error: Option<String>,
    /// The reply ran long and was ended at a sentence end
    /// ([`WRAP_UP_CHARS`]).
    pub wrapped_up: bool,
    pub started_at_ms: i64,
    /// From what you said to the model's first text.
    pub first_text_ms: Option<u64>,
    /// From what you said to the end of the reply (so far, while answering).
    pub total_ms: u64,
}

/// Everything on the Talk screen.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct VoiceChatSnapshot {
    pub model: AiModelInfo,
    /// Oldest first.
    pub turns: Vec<VoiceTurn>,
    /// True while the model is writing a reply.
    pub answering: bool,
    /// Earlier turns that no longer fit the model's context: it has
    /// forgotten them, though they stay on screen.
    pub forgotten_turns: u32,
}

#[derive(uniffi::Error, thiserror::Error, Clone, Debug, PartialEq, Eq)]
pub enum VoiceChatError {
    #[error("The model is still answering. Stop it first.")]
    Busy,
    #[error("Nothing was heard.")]
    NothingHeard,
}

/// One conversation with one model. Thread-safe.
#[derive(uniffi::Object)]
pub struct VoiceChat {
    model: Arc<dyn LanguageModel>,
    state: Arc<Mutex<ChatState>>,
}

#[derive(Default)]
struct ChatState {
    next_id: u64,
    turns: Vec<Turn>,
    model: Option<AiModelInfo>,
    forgotten: u32,
    /// Times it spoke up on its own since you last spoke.
    unanswered_speak_ups: u32,
}

struct Turn {
    record: VoiceTurn,
    started: Instant,
    out: Arc<ReplyOut>,
    /// How much of the reply (in bytes) has gone to the voice.
    spoken: usize,
}

impl Turn {
    fn current(&self) -> VoiceTurn {
        let mut record = self.record.clone();
        if record.state == VoiceTurnState::Answering {
            record.reply = self.out.text();
            record.wrapped_up = self.out.is_wrapped();
            record.first_text_ms = self.out.first_text_ms();
            record.total_ms = self.started.elapsed().as_millis() as u64;
        }
        record
    }
}

#[uniffi::export]
impl VoiceChat {
    /// A conversation with `model` (iOS: `ForgeAppleModel()` or a
    /// `LlamaCppModel`).
    #[uniffi::constructor]
    pub fn new(model: Arc<dyn AiModel>) -> Arc<Self> {
        Arc::new(Self::with_model(Arc::new(HostModel(model))))
    }

    /// Asks the model again whether it can answer. Cheap.
    pub fn refresh_model(&self) -> AiModelInfo {
        let info: AiModelInfo = self.model.describe().into();
        lock(&self.state).model = Some(info.clone());
        info
    }

    pub fn snapshot(&self) -> VoiceChatSnapshot {
        let model = lock(&self.state).model.clone();
        let model = model.unwrap_or_else(|| self.refresh_model());
        let state = lock(&self.state);
        VoiceChatSnapshot {
            model,
            turns: state.turns.iter().map(Turn::current).collect(),
            answering: state
                .turns
                .last()
                .is_some_and(|t| t.record.state == VoiceTurnState::Answering),
            forgotten_turns: state.forgotten,
        }
    }

    /// Answers what was heard. Returns the turn's id at once; the reply
    /// streams into [`VoiceChat::snapshot`] and, sentence by sentence, into
    /// [`VoiceChat::take_speech`].
    /// With `cut_in`, you were still talking ([`ListenDecision::CutIn`]):
    /// the model is asked for a one-line reaction.
    pub fn send(&self, heard: String, cut_in: bool) -> Result<u64, VoiceChatError> {
        let heard = heard.trim().to_string();
        if heard.is_empty() {
            return Err(VoiceChatError::NothingHeard);
        }
        let note = cut_in.then_some(CUT_IN_NOTE);
        self.start_turn(heard, note, if cut_in { 80 } else { REPLY_TOKENS })
    }

    /// Whether the model should speak up on its own after `quiet_ms` of
    /// nobody talking: after [`SPEAK_UP_AFTER_MS`], waiting longer each
    /// time you don't answer, and not at all after
    /// [`SPEAK_UP_UNANSWERED_LIMIT`] tries until you speak again.
    pub fn should_speak_up(&self, quiet_ms: u32) -> bool {
        let state = lock(&self.state);
        let unanswered = state.unanswered_speak_ups as usize;
        let answering = state
            .turns
            .last()
            .is_some_and(|t| t.record.state == VoiceTurnState::Answering);
        !answering
            && SPEAK_UP_AFTER_MS
                .get(unanswered)
                .is_some_and(|&after| quiet_ms >= after)
    }

    /// The model speaks without being asked: picks the conversation up,
    /// follows something said earlier, or starts something new.
    pub fn speak_up(&self) -> Result<u64, VoiceChatError> {
        self.start_turn(String::new(), Some(SPEAK_UP_NOTE), 120)
    }
}

impl VoiceChat {
    /// Starts a turn answering `heard` (empty: the model speaks up), with
    /// `note` added to the instructions.
    fn start_turn(
        &self,
        heard: String,
        note: Option<&str>,
        max_tokens: u32,
    ) -> Result<u64, VoiceChatError> {
        let context = self.model.describe().context_tokens;
        let (id, out, request) = {
            let mut state = lock(&self.state);
            if state
                .turns
                .last()
                .is_some_and(|t| t.record.state == VoiceTurnState::Answering)
            {
                return Err(VoiceChatError::Busy);
            }
            // Only the turns that stay on screen once this one is added.
            let keep_from = state.turns.len().saturating_sub(TURN_LIMIT - 1);
            let heard = fit_utterance(heard, context);
            let (mut request, forgotten) = request_for(&state.turns[keep_from..], &heard, context);
            // Counted when the turn is admitted, under the same lock as
            // `clear`: your words reset it, its own speaking up counts.
            if heard.is_empty() {
                state.unanswered_speak_ups += 1;
            } else {
                state.unanswered_speak_ups = 0;
            }
            if let Some(note) = note {
                request.messages[0].content = format!("{VOICE_INSTRUCTIONS}\n\n{note}");
            }
            request.max_tokens = max_tokens;
            state.forgotten = forgotten;
            state.next_id += 1;
            let id = state.next_id;
            let started = Instant::now();
            let out = Arc::new(ReplyOut::new(started, WRAP_UP_CHARS));
            state.turns.push(Turn {
                record: VoiceTurn {
                    id,
                    spontaneous: heard.is_empty(),
                    heard,
                    reply: String::new(),
                    state: VoiceTurnState::Answering,
                    error: None,
                    wrapped_up: false,
                    started_at_ms: now_ms(),
                    first_text_ms: None,
                    total_ms: 0,
                },
                started,
                out: Arc::clone(&out),
                spoken: 0,
            });
            if state.turns.len() > TURN_LIMIT {
                let extra = state.turns.len() - TURN_LIMIT;
                state.turns.drain(..extra);
            }
            (id, out, request)
        };
        logging::info!(target: "voice_chat", "turn {id} started");
        let model = Arc::clone(&self.model);
        let state = Arc::clone(&self.state);
        let spawned = std::thread::Builder::new()
            .name("voice-chat".into())
            .spawn(move || {
                let result = model.generate(request, Arc::clone(&out) as Arc<dyn TextOut>);
                finish(&state, id, result.err());
            });
        if let Err(err) = spawned {
            finish(
                &self.state,
                id,
                Some(AiError::Engine {
                    reason: err.to_string(),
                }),
            );
        }
        Ok(id)
    }
}

#[uniffi::export]
impl VoiceChat {
    /// The parts of the newest reply that are ready to be read aloud and
    /// haven't been handed out yet, in order, cleaned for a voice. While
    /// the model writes, only whole sentences; once it has finished, the
    /// rest. Each piece is handed out once.
    pub fn take_speech(&self) -> Vec<String> {
        let mut state = lock(&self.state);
        let Some(turn) = state.turns.last_mut() else {
            return Vec::new();
        };
        let (reply, finished) = match turn.record.state {
            // Stopped but not yet ended: nothing more is spoken. (A wrap-up
            // still speaks its last sentence.)
            VoiceTurnState::Answering if turn.out.was_stopped() => return Vec::new(),
            VoiceTurnState::Answering => (turn.out.text(), false),
            // A stopped reply isn't spoken any further.
            VoiceTurnState::Stopped => return Vec::new(),
            _ => (turn.record.reply.clone(), true),
        };
        let (pieces, spoken) = ready_to_speak(&reply, turn.spoken, finished);
        turn.spoken = spoken;
        pieces
    }

    /// Stops the reply being written. What was written so far stays, and
    /// nothing more of it is spoken.
    pub fn stop(&self) {
        if let Some(turn) = lock(&self.state).turns.last() {
            if turn.record.state == VoiceTurnState::Answering {
                turn.out.stop();
            }
        }
    }

    /// Starts a new conversation: the model forgets everything said.
    pub fn clear(&self) {
        let mut state = lock(&self.state);
        if let Some(turn) = state.turns.last() {
            turn.out.stop();
        }
        // `next_id` carries on, so a late end of a cleared turn finds no
        // turn to change.
        state.turns.clear();
        state.forgotten = 0;
        state.unanswered_speak_ups = 0;
    }
}

impl VoiceChat {
    pub fn with_model(model: Arc<dyn LanguageModel>) -> Self {
        forge_runtime::logging::init();
        Self {
            model,
            state: Arc::new(Mutex::new(ChatState::default())),
        }
    }
}

/// Ends turn `id` with the model's result.
fn finish(state: &Mutex<ChatState>, id: u64, error: Option<AiError>) {
    let mut state = lock(state);
    let Some(turn) = state.turns.iter_mut().find(|t| t.record.id == id) else {
        return;
    };
    if turn.record.state != VoiceTurnState::Answering {
        return;
    }
    turn.record = turn.current();
    let reply = turn.record.reply.clone();
    (turn.record.state, turn.record.error) = if turn.out.is_wrapped() && !turn.out.was_stopped() {
        // The model may report its own stop; this ending was ours.
        (VoiceTurnState::Done, None)
    } else {
        outcome(&reply, error, turn.out.was_stopped())
    };
    logging::info!(
        target: "voice_chat",
        "turn {id} ended {:?} after {} ms (first text {:?} ms)",
        turn.record.state,
        turn.record.total_ms,
        turn.record.first_text_ms
    );
}

fn outcome(reply: &str, error: Option<AiError>, stopped: bool) -> (VoiceTurnState, Option<String>) {
    match error {
        Some(AiError::Stopped) => (VoiceTurnState::Stopped, None),
        Some(_) if stopped => (VoiceTurnState::Stopped, None),
        Some(AiError::Refused { reason }) => (VoiceTurnState::Refused, Some(reason)),
        Some(other) => (VoiceTurnState::Failed, Some(other.to_string())),
        None if stopped => (VoiceTurnState::Stopped, None),
        None if reply.trim().is_empty() => (
            VoiceTurnState::Failed,
            Some("The model gave an empty answer.".into()),
        ),
        None => (VoiceTurnState::Done, None),
    }
}

/// The request for a new turn: the instructions, as many of the latest
/// earlier exchanges as fit the model's context, and what was just heard.
/// Also returns how many earlier turns were left out.
fn request_for(turns: &[Turn], heard: &str, context_tokens: u32) -> (ChatRequest, u32) {
    // Failed and refused turns would only teach the model to fail again.
    let earlier: Vec<(&str, String)> = turns
        .iter()
        .filter(|t| {
            matches!(
                t.record.state,
                VoiceTurnState::Done | VoiceTurnState::Stopped
            )
        })
        .map(|t| {
            let reply = t.current().reply;
            let reply = if t.record.state == VoiceTurnState::Stopped {
                // You spoke over it: it said only what reached the voice,
                // and should know it was cut off.
                let said = reply.get(..t.spoken).unwrap_or(&reply);
                format!("{} …", said.trim())
            } else {
                reply
            };
            let said = if t.record.spontaneous {
                QUIET_MOMENT
            } else {
                t.record.heard.as_str()
            };
            (said, reply)
        })
        .filter(|(_, reply)| !reply.trim().trim_end_matches('…').trim().is_empty())
        .collect();

    // What the model reads, with room for the reply and a margin for the
    // estimate (about four characters a token) and the chat format.
    let budget = (context_tokens as usize)
        .saturating_sub(REPLY_TOKENS as usize)
        .saturating_sub(text::estimate_tokens(VOICE_INSTRUCTIONS) + 8)
        .saturating_sub(text::estimate_tokens(heard) + 8)
        .saturating_sub(context_tokens as usize / 10);
    let mut used = 0;
    let mut kept = 0;
    for (said, reply) in earlier.iter().rev() {
        let cost = text::estimate_tokens(said) + text::estimate_tokens(reply) + 16;
        if used + cost > budget {
            break;
        }
        used += cost;
        kept += 1;
    }
    let mut messages = vec![ChatMessage::system(VOICE_INSTRUCTIONS)];
    for (said, reply) in &earlier[earlier.len() - kept..] {
        messages.push(ChatMessage::user(*said));
        messages.push(ChatMessage::assistant(reply.clone()));
    }
    messages.push(ChatMessage::user(if heard.is_empty() {
        QUIET_MOMENT
    } else {
        heard
    }));
    let request = ChatRequest {
        model: None,
        messages,
        max_tokens: REPLY_TOKENS,
        temperature: 0.7,
    };
    (request, (earlier.len() - kept) as u32)
}

/// The pieces of `reply` after byte `from` that are ready to speak, and the
/// new position. Unfinished replies give whole sentences only (or, when a
/// sentence runs long, up to its last comma or space).
fn ready_to_speak(reply: &str, from: usize, finished: bool) -> (Vec<String>, usize) {
    let from = from.min(reply.len());
    let rest = &reply[from..];
    let end = if finished {
        rest.len()
    } else {
        match last_sentence_end(rest) {
            Some(end) => end,
            None if rest.chars().count() > LONG_PIECE_CHARS => last_soft_break(rest).unwrap_or(0),
            None => 0,
        }
    };
    if end == 0 {
        return (Vec::new(), from);
    }
    let pieces = split_sentences(&rest[..end])
        .into_iter()
        .map(speakable)
        .filter(|p| p.chars().any(char::is_alphanumeric))
        .collect();
    (pieces, from + end)
}

/// What the listener should do with what it has heard so far.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListenDecision {
    /// Keep listening: nothing yet, or you are mid-thought.
    Wait,
    /// You've finished: answer.
    Answer,
    /// You're still going after a long stretch: take the next short pause
    /// to cut in, briefly ([`VoiceChat::send`] with `cut_in`).
    CutIn,
}

/// A pause this long always ends what you said.
pub const LONG_PAUSE_MS: u32 = 2_200;
/// A pause this long ends it when the words so far sound finished (they
/// don't end on "and", "so", "um" and the like). People pause for most of
/// a second between sentences while still going, so this is longer than
/// that (on the phone, 0.75 s cut a stretch of talking into several turns).
pub const SHORT_PAUSE_MS: u32 = 1_300;
/// A pause this long ends it after a question (speech recognition adds the
/// "?"): you're waiting for the answer.
pub const QUESTION_PAUSE_MS: u32 = 700;
/// After this much talking the model may cut in at a short breath.
pub const CUT_IN_AFTER_MS: u32 = 30_000;
pub const CUT_IN_AFTER_WORDS: u32 = 75;
/// The breath it cuts in at.
pub const CUT_IN_PAUSE_MS: u32 = 500;

/// Words that leave a sentence open: a pause after one is you thinking,
/// not finishing.
const OPEN_ENDINGS: &[&str] = &[
    "and", "but", "or", "so", "because", "if", "then", "the", "a", "an", "to", "of", "with",
    "that", "um", "uh", "er", "erm", "like", "which", "when", "while", "my", "your", "is", "are",
    "was", "i", "for", "in", "on", "at", "about", "just",
];

/// Turn-taking while you speak: given what speech recognition has heard
/// (`heard`), how long since it last changed (`silence_ms`) and how long
/// you have been talking (`speaking_ms`), whether to answer now.
#[uniffi::export]
pub fn voice_turn_decision(heard: String, silence_ms: u32, speaking_ms: u32) -> ListenDecision {
    let words = words(&heard);
    if words.is_empty() {
        return ListenDecision::Wait;
    }
    if silence_ms >= LONG_PAUSE_MS {
        return ListenDecision::Answer;
    }
    let open = words
        .last()
        .is_some_and(|w| OPEN_ENDINGS.contains(&w.as_str()));
    let question = heard.trim_end().ends_with('?');
    if !open && (silence_ms >= SHORT_PAUSE_MS || (question && silence_ms >= QUESTION_PAUSE_MS)) {
        return ListenDecision::Answer;
    }
    let long = speaking_ms >= CUT_IN_AFTER_MS || words.len() as u32 >= CUT_IN_AFTER_WORDS;
    if long && silence_ms >= CUT_IN_PAUSE_MS && !open {
        return ListenDecision::CutIn;
    }
    ListenDecision::Wait
}

/// Whether what the microphone heard while the reply was being read out
/// (`heard`) is you talking over it, rather than the phone hearing its own
/// voice (`being_said`, the reply's text): at least two words that aren't
/// in the reply.
#[uniffi::export]
pub fn voice_is_barge_in(heard: String, being_said: String) -> bool {
    let said: std::collections::HashSet<String> = words(&being_said).into_iter().collect();
    // The voice reads "12:30" as "twelve thirty": the words for the numbers
    // the reply wrote as digits are its own voice too (only those numbers,
    // so "wait a second" still counts).
    let spoken = spoken_numbers(&being_said);
    words(&heard)
        .iter()
        .filter(|w| !said.contains(*w) && !spoken.contains(w.as_str()))
        .filter(|w| !(!spoken.is_empty() && w.chars().all(|c| c.is_ascii_digit())))
        .count()
        >= 2
}

/// `heard`, cut to its most recent words when it alone would leave no room
/// in the model's context for the instructions and the reply (a very long
/// stretch of talking).
fn fit_utterance(heard: String, context_tokens: u32) -> String {
    let room = (context_tokens as usize)
        .saturating_sub(REPLY_TOKENS as usize)
        .saturating_sub(
            text::estimate_tokens(VOICE_INSTRUCTIONS) + text::estimate_tokens(CUT_IN_NOTE) + 32,
        )
        .saturating_sub(context_tokens as usize / 10);
    if text::estimate_tokens(&heard) <= room {
        return heard;
    }
    // About four characters a token.
    let keep = room * 4;
    let start = heard
        .char_indices()
        .rev()
        .nth(keep.saturating_sub(1))
        .map_or(0, |(i, _)| i);
    let tail = &heard[start..];
    let tail = tail.split_once(' ').map_or(tail, |(_, rest)| rest);
    format!("… {}", tail.trim())
}

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

/// Words a recogniser may write for the numbers `text` wrote as digits:
/// each number spelled out ("2026": "two thousand twenty six"), read in
/// pairs ("twenty twenty six"), digit by digit ("oh", "four"), as an
/// ordinal when written "4th", and the words that go with numbers
/// ("point", "percent", "o'clock").
fn spoken_numbers(text: &str) -> std::collections::HashSet<&'static str> {
    let mut out = std::collections::HashSet::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        let run: String = chars[start..i].iter().collect();
        for d in run.chars() {
            out.insert(ONES[d.to_digit(10).unwrap_or(0) as usize]);
        }
        out.insert("oh");
        if let Ok(n) = run.parse::<u64>() {
            spell(n, &mut out);
            if run.len() == 4 {
                spell(n / 100, &mut out);
                spell(n % 100, &mut out);
            }
            let suffix: String = chars[i..].iter().take(2).collect::<String>().to_lowercase();
            if ["st", "nd", "rd", "th"].contains(&suffix.as_str()) {
                if let Some(ordinal) = ordinal(n % 100) {
                    out.insert(ordinal);
                }
            }
        }
        for word in [
            "point", "percent", "per", "cent", "o'clock", "am", "pm", "and",
        ] {
            out.insert(word);
        }
    }
    out
}

/// `n` in English words, into `out` (up to the billions).
fn spell(n: u64, out: &mut std::collections::HashSet<&'static str>) {
    for (size, name) in [
        (1_000_000_000, "billion"),
        (1_000_000, "million"),
        (1_000, "thousand"),
    ] {
        if n >= size {
            spell(n / size % 1000, out);
            out.insert(name);
        }
    }
    let n = n % 1000;
    if n >= 100 {
        out.insert(ONES[(n / 100) as usize]);
        out.insert("hundred");
    }
    let n = n % 100;
    if n < 20 {
        if n > 0 || out.is_empty() {
            out.insert(ONES[n as usize]);
        }
    } else {
        out.insert(TENS[(n / 10) as usize]);
        if !n.is_multiple_of(10) {
            out.insert(ONES[(n % 10) as usize]);
        }
    }
}

/// The ordinal word ending `n` (below 100): "fourth", "twenty-first" ends
/// in "first".
fn ordinal(n: u64) -> Option<&'static str> {
    const ORDINALS: [&str; 20] = [
        "zeroth",
        "first",
        "second",
        "third",
        "fourth",
        "fifth",
        "sixth",
        "seventh",
        "eighth",
        "ninth",
        "tenth",
        "eleventh",
        "twelfth",
        "thirteenth",
        "fourteenth",
        "fifteenth",
        "sixteenth",
        "seventeenth",
        "eighteenth",
        "nineteenth",
    ];
    const TENTHS: [&str; 10] = [
        "",
        "",
        "twentieth",
        "thirtieth",
        "fortieth",
        "fiftieth",
        "sixtieth",
        "seventieth",
        "eightieth",
        "ninetieth",
    ];
    match n {
        0..=19 => Some(ORDINALS[n as usize]),
        _ if n.is_multiple_of(10) => Some(TENTHS[(n / 10) as usize]),
        _ => Some(ORDINALS[(n % 10) as usize]),
    }
}

/// Lower-case words, apostrophes kept.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}')
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .map(|w| w.to_lowercase().replace('\u{2019}', "'"))
        .collect()
}

/// How long a quiet spell lasts before the model speaks up on its own: the
/// first time, then after each try you don't answer. After the last it
/// waits for you.
pub const SPEAK_UP_AFTER_MS: [u32; 3] = [15_000, 40_000, 90_000];
pub const SPEAK_UP_UNANSWERED_LIMIT: u32 = SPEAK_UP_AFTER_MS.len() as u32;

/// What the model reads in place of your words when it speaks up.
pub const QUIET_MOMENT: &str = "(A quiet moment: nobody has said anything for a while.)";

/// Added for a turn where the model speaks up on its own.
pub const SPEAK_UP_NOTE: &str = "There has been a quiet moment and you are speaking up \
on your own, unprompted, the way a friend in the room would. Pick up something from \
earlier in the conversation, share a thought, or start something new and interesting. \
One or two sentences. Don't ask whether they are still there, and don't mention the \
silence.";

/// Added for a turn where the model cuts in while you're still talking.
pub const CUT_IN_NOTE: &str = "They are still talking and you are cutting in at a pause, \
the way a friend would: react in one short sentence, or ask one short question.";

/// Where a reply longer than `limit` characters should end: just after
/// the first sentence end past the limit. `None` while it is shorter, or
/// until that sentence ends.
fn wrap_up_point(reply: &str, limit: usize) -> Option<usize> {
    let (from, _) = reply.char_indices().nth(limit)?;
    // The sentence end may be the character just before the limit, with
    // its space after it.
    let from = reply[..from]
        .char_indices()
        .next_back()
        .map_or(from, |(i, _)| i);
    first_sentence_end(&reply[from..]).map(|end| from + end)
}

/// The bytes just after each sentence end in `text`: a full stop,
/// question or exclamation mark (with any closing quote, bracket or
/// Markdown mark after it) followed by a space, or a line break. "3.5" and
/// a sentence still being written don't count.
fn sentence_ends(text: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\n' {
            ends.push(i + 1);
            continue;
        }
        if !matches!(c, '.' | '!' | '?' | '。' | '！' | '？') {
            continue;
        }
        let mut end = i + c.len_utf8();
        while let Some(&(j, n)) = chars.peek() {
            if matches!(
                n,
                '*' | '_' | '"' | '\'' | ')' | ']' | '\u{201D}' | '\u{2019}'
            ) {
                end = j + n.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        if chars.peek().is_some_and(|(_, n)| n.is_whitespace()) {
            ends.push(end);
        }
    }
    ends
}

fn first_sentence_end(text: &str) -> Option<usize> {
    sentence_ends(text).first().copied()
}

fn last_sentence_end(text: &str) -> Option<usize> {
    sentence_ends(text).last().copied()
}

/// `text` cut at its sentence ends.
fn split_sentences(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    for end in sentence_ends(text).into_iter().chain([text.len()]) {
        if end > start {
            pieces.push(&text[start..end]);
            start = end;
        }
    }
    pieces
}

/// The byte just after the last comma (or failing that, the last space) in
/// `text`.
fn last_soft_break(text: &str) -> Option<usize> {
    text.rfind([',', ';', ':'])
        .map(|i| i + 1)
        .or_else(|| text.rfind(' '))
        .filter(|&i| i > 0)
}

/// A piece of the reply as a voice should say it: no Markdown marks, list
/// bullets or stray symbols a voice would read out ("asterisk").
pub fn speakable(piece: &str) -> String {
    let mut out = String::with_capacity(piece.len());
    for line in piece.lines() {
        let mut line = line.trim();
        line = line.trim_start_matches('#').trim_start();
        for bullet in ["- ", "• ", "* ", "> "] {
            if let Some(rest) = line.strip_prefix(bullet) {
                line = rest;
            }
        }
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(
            line.chars()
                .filter(|c| !matches!(c, '*' | '`' | '#' | '_' | '~')),
        );
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The reply as it arrives, with its stop switch and the time of the first
/// text.
struct ReplyOut {
    started: Instant,
    inner: Mutex<(String, Option<u64>)>,
    /// Stopped by you.
    stopped: AtomicBool,
    /// Ended by the wrap-up rule.
    wrapped: AtomicBool,
    wrap_up_chars: usize,
}

impl ReplyOut {
    fn new(started: Instant, wrap_up_chars: usize) -> Self {
        Self {
            started,
            inner: Mutex::new((String::new(), None)),
            stopped: AtomicBool::new(false),
            wrapped: AtomicBool::new(false),
            wrap_up_chars,
        }
    }

    fn stop(&self) {
        // Under the text's lock, so no piece is added once this returns.
        let _inner = lock(&self.inner);
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn was_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn is_wrapped(&self) -> bool {
        self.wrapped.load(Ordering::SeqCst)
    }

    fn text(&self) -> String {
        lock(&self.inner).0.clone()
    }

    fn first_text_ms(&self) -> Option<u64> {
        lock(&self.inner).1
    }
}

impl TextOut for ReplyOut {
    fn push(&self, delta: &str) -> bool {
        let mut inner = lock(&self.inner);
        if self.is_stopped() {
            return false;
        }
        if inner.1.is_none() && !delta.trim().is_empty() {
            inner.1 = Some(self.started.elapsed().as_millis() as u64);
        }
        inner.0.push_str(delta);
        if let Some(end) = wrap_up_point(&inner.0, self.wrap_up_chars) {
            inner.0.truncate(end);
            self.wrapped.store(true, Ordering::SeqCst);
            return false;
        }
        true
    }

    fn is_stopped(&self) -> bool {
        self.was_stopped() || self.is_wrapped()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use forge_services::ai::{ModelInfo, Role, ScriptedModel};

    use super::*;

    fn chat(model: ScriptedModel) -> VoiceChat {
        VoiceChat::with_model(Arc::new(model))
    }

    fn wait_for_end(chat: &VoiceChat) -> VoiceTurn {
        for _ in 0..500 {
            let snapshot = chat.snapshot();
            if !snapshot.answering {
                if let Some(turn) = snapshot.turns.last() {
                    return turn.clone();
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the turn never ended");
    }

    #[test]
    fn a_turn_answers_what_was_heard() {
        let model = Arc::new(ScriptedModel::new(["Hello there. How are you?"]));
        let chat = VoiceChat::with_model(Arc::clone(&model) as Arc<dyn LanguageModel>);
        chat.send("  hi  ".into(), false).unwrap();
        let turn = wait_for_end(&chat);
        assert_eq!(turn.heard, "hi");
        assert_eq!(turn.reply, "Hello there. How are you?");
        assert_eq!(turn.state, VoiceTurnState::Done);
        let request = &model.requests()[0];
        assert_eq!(request.messages[0].role, Role::System);
        assert_eq!(request.prompt(), Some("hi"));
        assert_eq!(request.max_tokens, REPLY_TOKENS);
    }

    #[test]
    fn nothing_heard_is_refused() {
        let chat = chat(ScriptedModel::new(["unused"]));
        assert_eq!(
            chat.send("   ".into(), false),
            Err(VoiceChatError::NothingHeard)
        );
        assert!(chat.snapshot().turns.is_empty());
    }

    #[test]
    fn earlier_turns_reach_the_model() {
        let model = Arc::new(ScriptedModel::new(["I'm Bonsai.", "You asked my name."]));
        let chat = VoiceChat::with_model(Arc::clone(&model) as Arc<dyn LanguageModel>);
        chat.send("what's your name".into(), false).unwrap();
        wait_for_end(&chat);
        chat.send("what did I ask".into(), false).unwrap();
        wait_for_end(&chat);
        let request = &model.requests()[1];
        let contents: Vec<_> = request
            .messages
            .iter()
            .map(|m| (m.role, m.content.as_str()))
            .collect();
        assert_eq!(
            contents[1..],
            [
                (Role::User, "what's your name"),
                (Role::Assistant, "I'm Bonsai."),
                (Role::User, "what did I ask"),
            ]
        );
    }

    #[test]
    fn failed_turns_dont_reach_the_model() {
        let model = Arc::new(ScriptedModel::with_results([
            Err(AiError::Engine {
                reason: "boom".into(),
            }),
            Ok("Fine.".into()),
        ]));
        let chat = VoiceChat::with_model(Arc::clone(&model) as Arc<dyn LanguageModel>);
        chat.send("one".into(), false).unwrap();
        let turn = wait_for_end(&chat);
        assert_eq!(turn.state, VoiceTurnState::Failed);
        chat.send("two".into(), false).unwrap();
        wait_for_end(&chat);
        let request = &model.requests()[1];
        assert_eq!(
            request.messages.len(),
            2,
            "instructions and the new turn only"
        );
    }

    #[test]
    fn old_turns_are_forgotten_when_the_context_is_full() {
        let long = "word ".repeat(400);
        let replies: Vec<String> = (0..8).map(|_| long.clone()).collect();
        let model = Arc::new(ScriptedModel::new(replies).info(ModelInfo {
            id: "small".into(),
            name: "Small".into(),
            available: true,
            unavailable_reason: None,
            context_tokens: 2048,
        }));
        let chat = VoiceChat::with_model(Arc::clone(&model) as Arc<dyn LanguageModel>);
        for i in 0..8 {
            chat.send(format!("turn {i}"), false).unwrap();
            wait_for_end(&chat);
        }
        let last = model.requests().last().unwrap().clone();
        assert!(
            last.estimated_tokens() <= 2048,
            "{}",
            last.estimated_tokens()
        );
        assert!(chat.snapshot().forgotten_turns > 0);
        // The newest earlier turn is the one kept.
        assert_eq!(last.messages[last.messages.len() - 3].content, "turn 6");
    }

    #[test]
    fn a_busy_chat_refuses_a_second_turn_and_stop_ends_it() {
        let chat = chat(
            ScriptedModel::new(["one two three four five six seven eight nine ten"])
                .pause(Duration::from_millis(20)),
        );
        chat.send("go".into(), false).unwrap();
        assert_eq!(chat.send("again".into(), false), Err(VoiceChatError::Busy));
        chat.stop();
        let turn = wait_for_end(&chat);
        assert_eq!(turn.state, VoiceTurnState::Stopped);
        assert!(
            chat.take_speech().is_empty(),
            "a stopped reply isn't spoken"
        );
        chat.send("again".into(), false).unwrap();
        wait_for_end(&chat);
    }

    #[test]
    fn a_finished_reply_is_spoken_once() {
        let chat = chat(ScriptedModel::new([
            "**Sure.** Here are\n- apples\n- pears",
        ]));
        chat.send("fruit".into(), false).unwrap();
        wait_for_end(&chat);
        assert_eq!(
            chat.take_speech(),
            ["Sure.", "Here are", "apples", "pears"].map(String::from)
        );
        assert!(chat.take_speech().is_empty());
    }

    #[test]
    fn only_whole_sentences_are_spoken_while_writing() {
        let (pieces, at) = ready_to_speak("Hello there. How are", 0, false);
        assert_eq!(pieces, ["Hello there."]);
        assert_eq!(at, "Hello there.".len());
        let (pieces, at) = ready_to_speak("Hello there. How are you? I", at, false);
        assert_eq!(pieces, ["How are you?"]);
        let (pieces, _) = ready_to_speak("Hello there. How are you? I", at, true);
        assert_eq!(pieces, ["I"]);
        // A decimal point isn't a sentence end.
        let (pieces, _) = ready_to_speak("It is 3.5 metres", 0, false);
        assert!(pieces.is_empty());
    }

    #[test]
    fn a_long_sentence_is_spoken_at_a_comma() {
        let long = format!("{}, and then more", "a very long clause ".repeat(15));
        let (pieces, at) = ready_to_speak(&long, 0, false);
        assert_eq!(pieces.len(), 1);
        assert!(pieces[0].ends_with(','));
        assert_eq!(&long[at..], " and then more");
    }

    #[test]
    fn speakable_drops_marks_a_voice_would_read() {
        assert_eq!(speakable("## Title"), "Title");
        assert_eq!(speakable("* **bold** and `code`"), "bold and code");
        assert_eq!(speakable("1. First\n2. Second"), "1. First 2. Second");
    }

    #[test]
    fn a_long_reply_wraps_up_at_a_sentence_end() {
        let sentence = "This is one more sentence about the topic. ";
        let model = ScriptedModel::new([sentence.repeat(30)]);
        let chat = chat(model);
        chat.send("tell me everything".into(), false).unwrap();
        let turn = wait_for_end(&chat);
        assert_eq!(turn.state, VoiceTurnState::Done);
        assert!(turn.wrapped_up);
        assert!(turn.reply.ends_with("topic."), "{}", turn.reply);
        assert!(turn.reply.len() >= WRAP_UP_CHARS);
        assert!(turn.reply.len() < WRAP_UP_CHARS + sentence.len());
        let spoken = chat.take_speech().join(" ");
        assert_eq!(spoken, turn.reply);
    }

    #[test]
    fn a_pause_ends_a_finished_thought() {
        use ListenDecision::*;
        assert_eq!(voice_turn_decision("".into(), 5_000, 0), Wait);
        // A pause between sentences while you're still going isn't the end.
        assert_eq!(
            voice_turn_decision("I had a long day.".into(), 800, 2_000),
            Wait
        );
        assert_eq!(
            voice_turn_decision("I had a long day.".into(), 1_400, 2_000),
            Answer
        );
        // A question is answered sooner.
        assert_eq!(
            voice_turn_decision("What time is it?".into(), 400, 2_000),
            Wait
        );
        assert_eq!(
            voice_turn_decision("What time is it?".into(), 800, 2_000),
            Answer
        );
        // Thinking mid-sentence: a short pause isn't the end.
        assert_eq!(
            voice_turn_decision("I went to the".into(), 1_400, 2_000),
            Wait
        );
        assert_eq!(
            voice_turn_decision("Is it the um?".into(), 1_000, 2_000),
            Wait
        );
        assert_eq!(
            voice_turn_decision("I went to the".into(), 2_300, 2_000),
            Answer
        );
    }

    #[test]
    fn it_cuts_in_after_a_long_stretch() {
        use ListenDecision::*;
        let long = "and then we walked down the road ".repeat(12);
        let long = format!("{long}and it was raining");
        assert_eq!(voice_turn_decision(long.clone(), 300, 40_000), Wait);
        assert_eq!(voice_turn_decision(long.clone(), 600, 40_000), CutIn);
        assert_eq!(voice_turn_decision("short one".into(), 600, 4_000), Wait);
    }

    #[test]
    fn a_cut_in_asks_for_a_short_reaction() {
        let model = Arc::new(ScriptedModel::new(["Wow."]));
        let chat = VoiceChat::with_model(Arc::clone(&model) as Arc<dyn LanguageModel>);
        chat.send("so much happened".into(), true).unwrap();
        wait_for_end(&chat);
        let request = &model.requests()[0];
        assert!(request.instructions().contains(CUT_IN_NOTE));
        assert_eq!(request.max_tokens, 80);
    }

    #[test]
    fn its_own_voice_is_not_a_barge_in() {
        let said = "The weather in Edinburgh is cold today, so take a coat.";
        assert!(!voice_is_barge_in(
            "weather in Edinburgh is cold".into(),
            said.into()
        ));
        assert!(!voice_is_barge_in("okay".into(), said.into()));
        assert!(voice_is_barge_in("wait hang on".into(), said.into()));
        assert!(voice_is_barge_in(
            "no stop that's wrong".into(),
            said.into()
        ));
    }

    #[test]
    fn a_stopped_reply_is_remembered_as_far_as_it_was_spoken() {
        let model = Arc::new(
            ScriptedModel::new(["First part. Second part never heard", "Okay."])
                .pause(Duration::from_millis(15)),
        );
        let chat = VoiceChat::with_model(Arc::clone(&model) as Arc<dyn LanguageModel>);
        chat.send("talk".into(), false).unwrap();
        let mut spoken = Vec::new();
        for _ in 0..400 {
            spoken.extend(chat.take_speech());
            if !spoken.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(spoken, ["First part."]);
        chat.stop();
        assert_eq!(wait_for_end(&chat).state, VoiceTurnState::Stopped);
        chat.send("wait".into(), false).unwrap();
        wait_for_end(&chat);
        let request = &model.requests()[1];
        assert_eq!(request.messages[2].content, "First part. …");
    }

    #[test]
    fn it_speaks_up_after_a_quiet_spell_and_backs_off() {
        let model = Arc::new(ScriptedModel::new([
            "Hi.",
            "Did you know?",
            "Also.",
            "And.",
            "Yes.",
        ]));
        let chat = VoiceChat::with_model(Arc::clone(&model) as Arc<dyn LanguageModel>);
        chat.send("hello".into(), false).unwrap();
        wait_for_end(&chat);
        assert!(!chat.should_speak_up(SPEAK_UP_AFTER_MS[0] - 1));
        assert!(chat.should_speak_up(SPEAK_UP_AFTER_MS[0]));
        chat.speak_up().unwrap();
        let turn = wait_for_end(&chat);
        assert!(turn.spontaneous);
        assert_eq!(turn.heard, "");
        let request = &model.requests()[1];
        assert!(request.instructions().contains(SPEAK_UP_NOTE));
        assert_eq!(request.prompt(), Some(QUIET_MOMENT));
        // Unanswered: it waits longer, then stops.
        assert!(!chat.should_speak_up(SPEAK_UP_AFTER_MS[0]));
        assert!(chat.should_speak_up(SPEAK_UP_AFTER_MS[1]));
        chat.speak_up().unwrap();
        wait_for_end(&chat);
        chat.speak_up().unwrap();
        wait_for_end(&chat);
        assert!(!chat.should_speak_up(u32::MAX));
        // You speak: it may speak up again.
        chat.send("sorry, back".into(), false).unwrap();
        wait_for_end(&chat);
        assert!(chat.should_speak_up(SPEAK_UP_AFTER_MS[0]));
        // Earlier spontaneous turns reach the model as quiet moments.
        let last = model.requests().last().unwrap().clone();
        assert!(last.messages.iter().any(|m| m.content == QUIET_MOMENT));
    }

    #[test]
    fn its_own_numbers_are_not_a_barge_in() {
        let said = "The train leaves at 12:30 from platform 4.";
        assert!(!voice_is_barge_in(
            "twelve thirty from platform four".into(),
            said.into()
        ));
        assert!(voice_is_barge_in("hang on what".into(), said.into()));
        // Only the reply's own numbers are its voice.
        assert!(voice_is_barge_in("wait a second".into(), said.into()));
        assert!(!voice_is_barge_in(
            "twenty twenty six on the 4th".into(),
            "It opens in 2026 on the 4th.".into()
        ));
        assert!(!voice_is_barge_in(
            "two thousand and twenty six fourth".into(),
            "It opens in 2026 on the 4th.".into()
        ));
    }

    #[test]
    fn a_very_long_utterance_is_cut_to_fit() {
        let model = Arc::new(ScriptedModel::new(["Okay."]).info(ModelInfo {
            id: "small".into(),
            name: "Small".into(),
            available: true,
            unavailable_reason: None,
            context_tokens: 1024,
        }));
        let chat = VoiceChat::with_model(Arc::clone(&model) as Arc<dyn LanguageModel>);
        let long = format!("{} the end", "blah ".repeat(2000));
        chat.send(long, false).unwrap();
        wait_for_end(&chat);
        let request = &model.requests()[0];
        assert!(
            request.estimated_tokens() <= 1024,
            "{}",
            request.estimated_tokens()
        );
        assert!(request.prompt().unwrap().ends_with("the end"));
    }

    #[test]
    fn a_stop_after_a_wrap_up_counts_as_stopped() {
        let out = ReplyOut::new(Instant::now(), 10);
        assert!(!out.push("One two three four. Five"));
        assert!(out.is_wrapped());
        out.stop();
        let chat = VoiceChat::with_model(Arc::new(ScriptedModel::new(["x"])));
        {
            let mut state = lock(&chat.state);
            state.turns.push(Turn {
                record: VoiceTurn {
                    id: 1,
                    spontaneous: false,
                    heard: "hi".into(),
                    reply: String::new(),
                    state: VoiceTurnState::Answering,
                    error: None,
                    wrapped_up: false,
                    started_at_ms: 0,
                    first_text_ms: None,
                    total_ms: 0,
                },
                started: Instant::now(),
                out: Arc::new(out),
                spoken: 0,
            });
        }
        assert!(chat.take_speech().is_empty());
        finish(&chat.state, 1, None);
        assert_eq!(chat.snapshot().turns[0].state, VoiceTurnState::Stopped);
    }

    #[test]
    fn clear_starts_again() {
        let chat = chat(ScriptedModel::new(["Hi.", "Hello."]));
        chat.send("a".into(), false).unwrap();
        wait_for_end(&chat);
        chat.clear();
        assert!(chat.snapshot().turns.is_empty());
    }
}
