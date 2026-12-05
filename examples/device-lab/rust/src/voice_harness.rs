//! Talk to Bonsai: hand Bonsai Harness a project by voice, hear how it's
//! going, and approve, answer or stop it by voice
//! (docs/talk-to-bonsai-plan.md, stages V1 and V2).
//!
//! The harness is unchanged: it plans, writes, runs and checks the work, and
//! evidence decides a pass. This is only the bridge. It decides whether
//! something you said is for Bonsai, holds the read-back that every change
//! waits on, matches a few fixed phrases, and turns the plan's changes into
//! short spoken lines. Swift calls the harness when an action says so.

use std::collections::HashMap;
use std::sync::Mutex;

use forge_runtime::lock;

use crate::harness::journal::TaskStatus;
use crate::harness::plan::PlanState;
use crate::harness::{HarnessPlan, HarnessPlanTask};

/// What Talk should do with something you said.
#[derive(uniffi::Enum, Clone, Debug, PartialEq, Eq)]
pub enum VoiceJobAction {
    /// Not for Bonsai: an ordinary turn of the conversation.
    PassToChat,
    /// Say this and do nothing else (a read-back, a status, a refusal).
    Say { text: String },
    /// Start Bonsai on `request` in the Python Lab project `project`
    /// (`start_custom_plan`), then say `say`.
    StartJob {
        request: String,
        project: String,
        say: String,
    },
    /// The plan waiting for approval: run it (`continue_plan`).
    Approve { say: String },
    /// The plan waiting for approval: drop it (`discard_plan`).
    Discard { say: String },
    /// Bonsai's question, answered (`answer_plan`).
    Answer { answer: String, say: String },
    /// Stop Bonsai now (`stop`).
    Stop { say: String },
}

/// What Bonsai is doing for you, for the screen.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceJobPhase {
    /// No job.
    Idle,
    /// A request read back, waiting for your yes.
    Confirming,
    /// Bonsai is on it.
    Working,
    /// Your answer to Bonsai's question, read back, waiting for your yes.
    ConfirmingAnswer,
}

/// The bridge between Talk and Bonsai Harness. One per Talk screen.
#[derive(uniffi::Object, Default)]
pub struct VoiceJob {
    state: Mutex<JobState>,
}

#[derive(Default)]
struct JobState {
    phase: Phase,
    /// What has already been said about the plan, so each change is said
    /// once. `seen.plan` is the job's own plan once Talk has seen it.
    seen: Seen,
    /// The job's request, to recognise its plan before Talk has seen it.
    request: Option<String>,
    /// The Python Lab project the job runs in.
    project: Option<String>,
    /// The project the Bonsai screen has open now, as Swift last said.
    open_project: Option<String>,
}

impl JobState {
    /// Whether `plan` is this job's own. Talk only reads out, approves,
    /// drops or answers its own plan: if the Bonsai screen moves to another
    /// project, that project's plan is left alone.
    fn owns(&self, plan: &HarnessPlan) -> bool {
        // Another project open on the Bonsai screen: its plan isn't the
        // job's, even with the same request.
        if self.elsewhere() {
            return false;
        }
        match (&self.seen.plan, &self.request) {
            (Some(id), _) => *id == plan.id,
            (None, Some(request)) => plan.request.trim().eq_ignore_ascii_case(request.trim()),
            (None, None) => false,
        }
    }

    /// Whether the Bonsai screen has another project open than the job's.
    /// Bonsai's controls act on the open project, so Talk leaves them be.
    fn elsewhere(&self) -> bool {
        matches!((&self.open_project, &self.project), (Some(open), Some(project)) if open != project)
    }

    fn moved_away(&self) -> VoiceJobAction {
        let text = match &self.project {
            Some(project) => format!(
                "The Bonsai screen is on another project. Open {} there to carry on with the job.",
                project.replace('-', " ")
            ),
            None => "The Bonsai screen is on another project.".into(),
        };
        VoiceJobAction::Say { text }
    }
}

#[derive(Default, Clone)]
enum Phase {
    #[default]
    Idle,
    Confirming {
        request: String,
        project: String,
    },
    Working,
    ConfirmingAnswer {
        answer: String,
        /// The question it answers and the tasks as they stood when it was
        /// asked, so a later question, even one worded the same, never gets
        /// this answer: being asked again means Recovery mode took a task up
        /// again, which changes the tasks.
        question: Option<String>,
        tasks: Vec<HarnessPlanTask>,
    },
}

#[derive(Default)]
struct Seen {
    plan: Option<String>,
    status: Option<PlanState>,
    tasks: HashMap<String, (TaskStatus, u32)>,
    question: Option<String>,
}

#[uniffi::export]
impl VoiceJob {
    #[uniffi::constructor]
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    pub fn phase(&self) -> VoiceJobPhase {
        match lock(&self.state).phase {
            Phase::Idle => VoiceJobPhase::Idle,
            Phase::Confirming { .. } => VoiceJobPhase::Confirming,
            Phase::Working => VoiceJobPhase::Working,
            Phase::ConfirmingAnswer { .. } => VoiceJobPhase::ConfirmingAnswer,
        }
    }

    /// Forget the job (the harness couldn't start it).
    pub fn reset(&self) {
        *lock(&self.state) = JobState::default();
    }

    /// The project the Bonsai screen has open, before each `hear` and
    /// `observe`, so a plan from another project is never taken for the
    /// job's.
    pub fn open_project(&self, project: Option<String>) {
        lock(&self.state).open_project = project;
    }

    /// Whether `plan` is this job's own, so the screen shows only that one.
    pub fn owns(&self, plan: HarnessPlan) -> bool {
        lock(&self.state).owns(&plan)
    }

    /// The project the job actually runs in, when Swift had to pick
    /// another name because the first was taken.
    pub fn started(&self, project: String) {
        lock(&self.state).project = Some(project);
    }

    /// Talk ended or a new conversation began: drop anything waiting for
    /// a yes (a hand-over or an answer), but keep a job Bonsai is on.
    pub fn forget_unconfirmed(&self) {
        let mut state = lock(&self.state);
        match state.phase {
            Phase::Confirming { .. } => state.phase = Phase::Idle,
            Phase::ConfirmingAnswer { .. } => state.phase = Phase::Working,
            Phase::Idle | Phase::Working => {}
        }
    }

    /// Something you finished saying, with the harness's current plan (if
    /// any) and whether it is running. Called before the words go to the
    /// conversation, which gets them only on `PassToChat`.
    pub fn hear(&self, heard: String, plan: Option<HarnessPlan>, running: bool) -> VoiceJobAction {
        let mut state = lock(&self.state);
        let phase = state.phase.clone();
        match phase {
            Phase::Idle => {
                let owned = plan.as_ref().is_some_and(|p| state.owns(p));
                if owned && is_status_question(&heard) {
                    // The job Talk started has ended: its result again.
                    return VoiceJobAction::Say {
                        text: status_line(plan.as_ref(), running, state.project.as_deref()),
                    };
                }
                if running || plan.as_ref().is_some_and(is_open) {
                    // Bonsai is already busy with something started on its
                    // own screen: Talk can still tell you about it.
                    if is_status_question(&heard) {
                        return VoiceJobAction::Say {
                            text: status_line(plan.as_ref(), running, None),
                        };
                    }
                    if handover(&heard).is_some() {
                        return VoiceJobAction::Say {
                            text: "Bonsai is busy with another job. Stop it on the Bonsai screen first.".into(),
                        };
                    }
                    return VoiceJobAction::PassToChat;
                }
                match handover(&heard) {
                    Some(request) => {
                        let project = project_name(&request);
                        let text = format!(
                            "I'll ask Bonsai to {} in a new Python Lab project called {}. Shall I?",
                            spoken_request(&request),
                            project.replace('-', " ")
                        );
                        state.phase = Phase::Confirming { request, project };
                        VoiceJobAction::Say { text }
                    }
                    None => VoiceJobAction::PassToChat,
                }
            }
            Phase::Confirming { request, project } => {
                if is_yes(&heard) {
                    state.phase = Phase::Working;
                    state.seen = Seen::default();
                    state.request = Some(request.clone());
                    state.project = Some(project.clone());
                    VoiceJobAction::StartJob {
                        request,
                        project,
                        say:
                            "Okay. Bonsai is planning it now. I'll tell you when the plan is ready."
                                .into(),
                    }
                } else if is_no(&heard) {
                    state.phase = Phase::Idle;
                    VoiceJobAction::Say {
                        text: "Okay, I won't.".into(),
                    }
                } else {
                    // You moved on: the hand-over is dropped.
                    state.phase = Phase::Idle;
                    VoiceJobAction::PassToChat
                }
            }
            Phase::ConfirmingAnswer {
                answer,
                question,
                tasks,
            } => {
                // "Stop Bonsai" always wins, even over a waiting answer.
                if is_stop(&heard) {
                    state.phase = Phase::Working;
                    if state.elsewhere() {
                        return state.moved_away();
                    }
                    return VoiceJobAction::Stop {
                        say: "Stopping Bonsai.".into(),
                    };
                }
                if is_yes(&heard) {
                    state.phase = Phase::Working;
                    if plan.as_ref().is_some_and(|p| !state.owns(p)) {
                        return state.moved_away();
                    }
                    let still_asked = plan.as_ref().is_some_and(|p| {
                        p.status == PlanState::Blocked && p.question == question && p.tasks == tasks
                    });
                    if !still_asked {
                        // Answered on the Bonsai screen, or a new question
                        // came up: this answer was for the old one.
                        let text = match plan.as_ref().filter(|p| p.status == PlanState::Blocked) {
                            Some(p) => format!(
                                "Bonsai has a new question, so I didn't send that. {}",
                                p.question.as_deref().unwrap_or("What should I tell it?")
                            ),
                            None => "Bonsai has moved on, so I didn't send that.".into(),
                        };
                        return VoiceJobAction::Say { text };
                    }
                    state.seen.question = None;
                    VoiceJobAction::Answer {
                        answer,
                        say: "Okay, I've told Bonsai.".into(),
                    }
                } else {
                    state.phase = Phase::Working;
                    VoiceJobAction::Say {
                        text: "Okay. What should I tell Bonsai?".into(),
                    }
                }
            }
            Phase::Working => {
                if is_stop(&heard) {
                    if state.elsewhere() {
                        return state.moved_away();
                    }
                    return VoiceJobAction::Stop {
                        say: "Stopping Bonsai.".into(),
                    };
                }
                if plan.as_ref().is_some_and(|p| !state.owns(p)) {
                    if is_approve(&heard)
                        || is_discard(&heard)
                        || is_status_question(&heard)
                        || handover(&heard).is_some()
                    {
                        return state.moved_away();
                    }
                    return VoiceJobAction::PassToChat;
                }
                let status = plan.as_ref().map(|p| p.status);
                if status == Some(PlanState::AwaitingApproval) {
                    if is_approve(&heard) {
                        return VoiceJobAction::Approve {
                            say: "Starting the plan.".into(),
                        };
                    }
                    if is_no(&heard) || is_discard(&heard) {
                        // The job ends when the plan shows it was dropped
                        // (observe), so a discard that fails keeps it.
                        return VoiceJobAction::Discard {
                            say: "Okay, I've dropped the plan.".into(),
                        };
                    }
                }
                if status == Some(PlanState::Blocked) && !is_status_question(&heard) {
                    let answer = heard.trim().to_string();
                    let text =
                        format!("I'll tell Bonsai: {}. Okay?", trim_end_punctuation(&answer));
                    let question = plan.as_ref().and_then(|p| p.question.clone());
                    let tasks = plan.as_ref().map(|p| p.tasks.clone()).unwrap_or_default();
                    state.phase = Phase::ConfirmingAnswer {
                        answer,
                        question,
                        tasks,
                    };
                    return VoiceJobAction::Say { text };
                }
                if is_status_question(&heard) {
                    return VoiceJobAction::Say {
                        text: status_line(plan.as_ref(), running, state.project.as_deref()),
                    };
                }
                if handover(&heard).is_some() {
                    return VoiceJobAction::Say {
                        text: "Bonsai is still on the last job. Say stop Bonsai to end it first."
                            .into(),
                    };
                }
                VoiceJobAction::PassToChat
            }
        }
    }

    /// What to say about the plan since the last call: the plan is ready,
    /// a step passed or failed, it's trying again, it needs an answer, it's
    /// finished. Called on each tick while a job is on; each change is said
    /// once. Nothing is said about plans Talk didn't start.
    pub fn observe(&self, plan: Option<HarnessPlan>) -> Vec<String> {
        let mut state = lock(&self.state);
        if !matches!(state.phase, Phase::Working | Phase::ConfirmingAnswer { .. }) {
            return Vec::new();
        }
        let Some(plan) = plan else {
            return Vec::new();
        };
        if !state.owns(&plan) {
            return Vec::new();
        }
        let mut lines = Vec::new();
        let first_sight = state.seen.plan.as_deref() != Some(plan.id.as_str());
        if first_sight {
            // The job's plan, first seen: anything it already did counts
            // as said.
            state.seen = Seen {
                plan: Some(plan.id.clone()),
                ..Seen::default()
            };
        }

        for (index, task) in plan.tasks.iter().enumerate() {
            let before = state.seen.tasks.get(&task.id).copied();
            let now = (task.status, task.recoveries);
            if before == Some(now) {
                continue;
            }
            if first_sight {
                state.seen.tasks.insert(task.id.clone(), now);
                continue;
            }
            let step = index + 1;
            match task.status {
                TaskStatus::Completed if before.map(|b| b.0) != Some(TaskStatus::Completed) => {
                    lines.push(format!("Step {step} passed: {}.", short(&task.description)));
                }
                TaskStatus::Failed if before.map(|b| b.0) != Some(TaskStatus::Failed) => {
                    lines.push(format!("Step {step} failed."));
                }
                _ => {}
            }
            if task.recoveries > before.map_or(0, |b| b.1) {
                lines.push(format!("Bonsai is trying another way on step {step}."));
            }
            state.seen.tasks.insert(task.id.clone(), now);
        }

        if state.seen.status != Some(plan.status) {
            match plan.status {
                PlanState::AwaitingApproval => lines.push(plan_ready(&plan)),
                PlanState::Blocked => {
                    let question = plan
                        .question
                        .clone()
                        .or_else(|| plan.reason.clone())
                        .unwrap_or_else(|| "It's stuck and needs your help.".into());
                    if state.seen.question.as_deref() != Some(question.as_str()) {
                        lines.push(format!(
                            "Bonsai needs your answer: {}",
                            short_text(&question, 200)
                        ));
                        state.seen.question = Some(question);
                    }
                }
                PlanState::Completed => {
                    lines.push(finished(&plan, state.project.as_deref()));
                    state.phase = Phase::Idle;
                }
                PlanState::Failed => {
                    let why = plan
                        .reason
                        .as_deref()
                        .map(|r| format!(" {}", sentence(&short_text(r, 160))))
                        .unwrap_or_default();
                    lines.push(format!("Bonsai couldn't finish.{why}"));
                    state.phase = Phase::Idle;
                }
                PlanState::Stopped => {
                    lines.push("Bonsai has stopped.".into());
                    state.phase = Phase::Idle;
                }
                PlanState::Discarded => state.phase = Phase::Idle,
                PlanState::Planning | PlanState::Running => {}
            }
            state.seen.status = Some(plan.status);
        }
        lines
    }
}

/// Whether a plan is still going (or waiting on the person).
fn is_open(plan: &HarnessPlan) -> bool {
    matches!(
        plan.status,
        PlanState::Planning | PlanState::AwaitingApproval | PlanState::Running | PlanState::Blocked
    )
}

/// Verbs that ask for work.
const WORK_VERBS: &[&str] = &[
    "build",
    "write",
    "make",
    "create",
    "code",
    "fix",
    "program",
    "implement",
    "add",
    "do",
];

/// The request in `heard` when it asks Bonsai for work: you name Bonsai and
/// ask it to build, write, make or fix something. "Can you get Bonsai to
/// write a prime checker with tests?" is "write a prime checker with
/// tests". Naming Bonsai keeps an ordinary chat from starting a job.
#[uniffi::export]
pub fn voice_handover(heard: String) -> Option<String> {
    handover(&heard)
}

fn handover(heard: &str) -> Option<String> {
    let at = find_word(heard, "bonsai")?;
    let rest = heard[at + "bonsai".len()..].trim_start_matches([',', ':', '.', ' ', '—', '–', '-']);
    let mut words: Vec<&str> = rest.split_whitespace().collect();
    // "Bonsai to write …", "Bonsai, please write …", "Bonsai could you …".
    while let Some(first) = words.first() {
        let w = clean(first);
        if [
            "to", "please", "can", "could", "would", "will", "you", "go", "and",
        ]
        .contains(&w.as_str())
        {
            words.remove(0);
        } else {
            break;
        }
    }
    let first = words.first().map(|w| clean(w))?;
    if !WORK_VERBS.contains(&first.as_str()) || words.len() < 2 {
        return None;
    }
    let request = trim_end_punctuation(&words.join(" "));
    Some(request)
}

/// Where the ASCII `word` starts in `text` as a whole word, ignoring case.
/// The offset is into `text` itself, so it is safe to slice with
/// (lowercasing first can change the length of other letters).
fn find_word(text: &str, word: &str) -> Option<usize> {
    let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    text.char_indices().map(|(at, _)| at).find(|&at| {
        text.get(at..at + word.len())
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(word))
            && boundary(text[..at].chars().next_back())
            && boundary(text[at + word.len()..].chars().next())
    })
}

fn clean(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

fn trim_end_punctuation(text: &str) -> String {
    text.trim()
        .trim_end_matches(['?', '.', '!', ','])
        .trim()
        .to_string()
}

/// The request as Talk repeats it ("write me a …" stays as you said it,
/// "your" and "my" turned around).
fn spoken_request(request: &str) -> String {
    request
        .split_whitespace()
        .map(|w| match clean(w).as_str() {
            "me" => "you",
            "my" => "your",
            _ => w,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Words left out of a project name.
const NAME_SKIP: &[&str] = &[
    "a",
    "an",
    "the",
    "me",
    "my",
    "for",
    "with",
    "and",
    "that",
    "which",
    "some",
    "little",
    "small",
    "simple",
    "quick",
    "tiny",
    "new",
    "python",
    "app",
    "application",
    "program",
    "script",
    "tests",
    "test",
    "it",
    "to",
    "of",
    "in",
    "on",
    "please",
    "you",
    "your",
    "can",
    "this",
    "basic",
];

/// A short Python Lab project name from the request: its first two words
/// that say what it is ("write a little expenses tracker with tests" is
/// "expenses-tracker").
#[uniffi::export]
pub fn voice_project_name(request: String) -> String {
    project_name(&request)
}

fn project_name(request: &str) -> String {
    let words: Vec<String> = request
        .split_whitespace()
        .map(clean)
        .filter(|w| !w.is_empty())
        .filter(|w| !WORK_VERBS.contains(&w.as_str()) && !NAME_SKIP.contains(&w.as_str()))
        .filter(|w| w.chars().all(|c| c.is_ascii_alphanumeric()))
        .take(2)
        .collect();
    if words.is_empty() {
        "voice-project".into()
    } else {
        words.join("-")
    }
}

fn is_phrase(heard: &str, phrases: &[&str]) -> bool {
    let words: Vec<String> = heard
        .split_whitespace()
        .map(clean)
        .filter(|w| !w.is_empty())
        .collect();
    let said = words.join(" ");
    phrases.iter().any(|p| said == *p)
}

fn contains_phrase(heard: &str, phrases: &[&str]) -> bool {
    let words: Vec<String> = heard
        .split_whitespace()
        .map(clean)
        .filter(|w| !w.is_empty())
        .collect();
    let said = format!(" {} ", words.join(" "));
    phrases.iter().any(|p| said.contains(&format!(" {p} ")))
}

/// A plain yes, said on its own (a yes inside a longer sentence isn't
/// taken as approval).
fn is_yes(heard: &str) -> bool {
    is_phrase(
        heard,
        &[
            "yes",
            "yeah",
            "yep",
            "yes please",
            "go ahead",
            "do it",
            "go on",
            "sure",
            "okay",
            "ok",
            "please do",
            "yes go ahead",
            "yes do it",
            "start it",
            "go for it",
        ],
    )
}

fn is_no(heard: &str) -> bool {
    is_phrase(
        heard,
        &[
            "no",
            "nope",
            "no thanks",
            "no thank you",
            "don't",
            "dont",
            "cancel",
            "never mind",
            "not now",
        ],
    )
}

fn is_approve(heard: &str) -> bool {
    is_yes(heard)
        || is_phrase(
            heard,
            &[
                "approve",
                "approve it",
                "approved",
                "run it",
                "start the plan",
                "run the plan",
                "go",
            ],
        )
}

fn is_discard(heard: &str) -> bool {
    is_phrase(
        heard,
        &[
            "scrap it",
            "drop it",
            "discard it",
            "discard",
            "throw it away",
        ],
    )
}

fn is_stop(heard: &str) -> bool {
    let words: Vec<String> = heard
        .split_whitespace()
        .map(clean)
        .filter(|w| !w.is_empty())
        .collect();
    let phrases = [
        "stop bonsai",
        "stop the job",
        "cancel the job",
        "stop the plan",
        "cancel the plan",
    ];
    phrases.iter().any(|phrase| {
        let phrase: Vec<&str> = phrase.split(' ').collect();
        words.windows(phrase.len()).enumerate().any(|(at, window)| {
            // "Don't stop Bonsai" is the opposite; "no, stop Bonsai" isn't.
            let negated =
                at > 0 && ["don't", "dont", "not", "never"].contains(&words[at - 1].as_str());
            window == phrase.as_slice() && !negated
        })
    })
}

fn is_status_question(heard: &str) -> bool {
    contains_phrase(
        heard,
        &[
            "how's it going",
            "hows it going",
            "how is it going",
            "what's it doing",
            "whats it doing",
            "what is it doing",
            "how far",
            "what's bonsai doing",
            "whats bonsai doing",
            "what is bonsai doing",
            "is it done",
            "is it finished",
            "what's the status",
            "whats the status",
            "where is it up to",
            "where's it up to",
            "wheres it up to",
        ],
    ) || is_phrase(heard, &["status", "progress"])
}

/// "How's it going?", from the plan's facts. `project` is the job's
/// project when the plan is Talk's own, and None for a plan started on the
/// Bonsai screen (which Talk can't approve).
fn status_line(plan: Option<&HarnessPlan>, running: bool, project: Option<&str>) -> String {
    let Some(plan) = plan else {
        return if running {
            "Bonsai is working on a task.".into()
        } else {
            "Bonsai isn't working on anything.".into()
        };
    };
    let total = plan.tasks.len();
    match plan.status {
        PlanState::Planning => "Bonsai is still writing the plan.".into(),
        PlanState::AwaitingApproval if project.is_some() => {
            format!("The plan has {total} steps and is waiting for you. Say go ahead to start it.")
        }
        PlanState::AwaitingApproval => format!(
            "The plan has {total} steps and is waiting for you. Approve it on the Bonsai screen."
        ),
        PlanState::Running => {
            let current = plan
                .tasks
                .iter()
                .position(|t| matches!(t.status, TaskStatus::Running | TaskStatus::Verifying));
            match current {
                Some(i) => format!(
                    "{} of {total} steps done. It's on step {}: {}.",
                    plan.passed,
                    i + 1,
                    short(&plan.tasks[i].description)
                ),
                None => format!("{} of {total} steps done.", plan.passed),
            }
        }
        PlanState::Blocked => format!(
            "It's waiting for your answer: {}",
            short_text(plan.question.as_deref().unwrap_or("it's stuck."), 200)
        ),
        PlanState::Completed => finished(plan, project),
        PlanState::Failed => "It couldn't finish.".into(),
        PlanState::Stopped => "It was stopped.".into(),
        PlanState::Discarded => "The plan was dropped.".into(),
    }
}

fn plan_ready(plan: &HarnessPlan) -> String {
    let steps: Vec<String> = plan
        .tasks
        .iter()
        .take(4)
        .map(|t| short(&t.description))
        .collect();
    let more = plan.tasks.len().saturating_sub(steps.len());
    let list = match steps.len() {
        0 => String::new(),
        1 => format!(": {}", steps[0]),
        _ => format!(": {}", steps.join("; ")),
    };
    let more = if more > 0 {
        format!(", and {more} more")
    } else {
        String::new()
    };
    let n = plan.tasks.len();
    let steps_word = if n == 1 { "step" } else { "steps" };
    format!("Bonsai has a plan in {n} {steps_word}{list}{more}. Shall I start it?")
}

fn finished(plan: &HarnessPlan, project: Option<&str>) -> String {
    let n = plan.tasks.len();
    let steps_word = if n == 1 { "step" } else { "steps" };
    let evidence = plan
        .reason
        .as_deref()
        .map(|r| format!(" {}", sentence(&short_text(r, 200))))
        .unwrap_or_default();
    let place = match project {
        Some(project) => format!(
            "The project is in Python Lab, called {}.",
            project.replace('-', " ")
        ),
        None => "The project is in Python Lab.".into(),
    };
    format!("Bonsai has finished: all {n} {steps_word} passed.{evidence} {place}")
}

/// A task description cut to its first sentence, at most about 80
/// characters, as a voice would read it.
fn short(description: &str) -> String {
    let text = plain(description);
    // A sentence ends at a stop followed by a space ("primes.py" doesn't
    // end one).
    let first = text
        .match_indices(['.', '!', '?'])
        .find(|(i, _)| text[i + 1..].starts_with(' '))
        .map_or(text.as_str(), |(i, _)| &text[..i]);
    trim_end_punctuation(&short_text(first, 80))
}

/// `text` without the Markdown marks a voice would read, keeping the
/// underscores of names like `test_app.py`.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '*' | '`' | '#'))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn short_text(text: &str, max: usize) -> String {
    let text = plain(text);
    if text.chars().count() <= max {
        return text;
    }
    // cut: a spoken summary of a task or reason, ending in "…"; the whole
    // text stays on Talk's screen
    let cut: String = text.chars().take(max).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{cut} …")
}

/// `text` ending with a full stop.
fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?', '…']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::HarnessPlanTask;

    fn task(id: &str, description: &str, status: TaskStatus) -> HarnessPlanTask {
        HarnessPlanTask {
            id: id.into(),
            description: description.into(),
            after: vec![],
            acceptance: vec![],
            status,
            result: None,
            recoveries: 0,
        }
    }

    fn plan(status: PlanState, tasks: Vec<HarnessPlanTask>) -> HarnessPlan {
        let passed = tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Completed)
            .count() as u32;
        HarnessPlan {
            id: "p1".into(),
            request: "write a prime checker".into(),
            status,
            reason: None,
            thought: String::new(),
            tasks,
            passed,
            acceptance: vec![],
            can_continue: false,
            question: None,
            tests_file: None,
            tests_to_check: None,
        }
    }

    fn two_tasks(a: TaskStatus, b: TaskStatus) -> Vec<HarnessPlanTask> {
        vec![
            task(
                "t1",
                "Write primes.py with is_prime(n). It returns a bool.",
                a,
            ),
            task("t2", "Write test_primes.py and run it", b),
        ]
    }

    #[test]
    fn naming_bonsai_with_a_job_hands_it_over() {
        assert_eq!(
            handover("Can you get Bonsai to write a little expenses tracker with tests?")
                .as_deref(),
            Some("write a little expenses tracker with tests")
        );
        assert_eq!(
            handover("bonsai, please build me a prime checker").as_deref(),
            Some("build me a prime checker")
        );
        assert_eq!(
            handover("Bonsai could you fix the bug in roman.py").as_deref(),
            Some("fix the bug in roman.py")
        );
        // Talking about Bonsai, or asking without naming it, isn't a job.
        assert_eq!(handover("What is Bonsai?"), None);
        assert_eq!(handover("I like bonsai trees"), None);
        assert_eq!(handover("Write me a poem about the sea"), None);
        assert_eq!(handover("bonsais are lovely, write about them"), None);
    }

    #[test]
    fn a_project_is_named_from_what_it_is() {
        assert_eq!(
            project_name("write a little expenses tracker with tests"),
            "expenses-tracker"
        );
        assert_eq!(project_name("build me a prime checker"), "prime-checker");
        assert_eq!(project_name("write it"), "voice-project");
    }

    #[test]
    fn a_hand_over_waits_for_a_plain_yes() {
        let job = VoiceJob::default();
        let said = job.hear("Bonsai, write me a prime checker".into(), None, false);
        let VoiceJobAction::Say { text } = said else {
            panic!("{said:?}")
        };
        assert!(text.contains("write you a prime checker"), "{text}");
        assert!(text.contains("prime checker"), "{text}");
        assert_eq!(job.phase(), VoiceJobPhase::Confirming);
        // A yes inside a longer sentence is not a yes.
        assert_eq!(
            job.hear("yes but first tell me a joke".into(), None, false),
            VoiceJobAction::PassToChat
        );
        assert_eq!(job.phase(), VoiceJobPhase::Idle);

        job.hear("Bonsai, write me a prime checker".into(), None, false);
        let started = job.hear("Yes, go ahead.".into(), None, false);
        assert!(matches!(
            started,
            VoiceJobAction::StartJob { ref request, ref project, .. }
                if request == "write me a prime checker" && project == "prime-checker"
        ));
        assert_eq!(job.phase(), VoiceJobPhase::Working);
    }

    #[test]
    fn no_drops_the_hand_over() {
        let job = VoiceJob::default();
        job.hear("Bonsai, build a game".into(), None, false);
        assert_eq!(
            job.hear("No thanks".into(), None, false),
            VoiceJobAction::Say {
                text: "Okay, I won't.".into()
            }
        );
        assert_eq!(job.phase(), VoiceJobPhase::Idle);
    }

    fn working() -> VoiceJob {
        let job = VoiceJob::default();
        job.hear("Bonsai, write a prime checker".into(), None, false);
        job.hear("yes".into(), None, false);
        job
    }

    #[test]
    fn the_plan_is_read_out_and_approved_by_voice() {
        let job = working();
        assert!(job
            .observe(Some(plan(PlanState::Planning, vec![])))
            .is_empty());
        let ready = plan(
            PlanState::AwaitingApproval,
            two_tasks(TaskStatus::Ready, TaskStatus::Ready),
        );
        let lines = job.observe(Some(ready.clone()));
        assert_eq!(
            lines,
            vec!["Bonsai has a plan in 2 steps: Write primes.py with is_prime(n); Write test_primes.py and run it. Shall I start it?"]
        );
        // Said once.
        assert!(job.observe(Some(ready.clone())).is_empty());
        // Ordinary chat while it waits still goes to the conversation.
        assert_eq!(
            job.hear("what's the weather like".into(), Some(ready.clone()), false),
            VoiceJobAction::PassToChat
        );
        assert_eq!(
            job.hear("Go ahead".into(), Some(ready.clone()), false),
            VoiceJobAction::Approve {
                say: "Starting the plan.".into()
            }
        );
    }

    #[test]
    fn approval_only_counts_while_a_plan_waits() {
        let job = working();
        let running = plan(
            PlanState::Running,
            two_tasks(TaskStatus::Running, TaskStatus::Ready),
        );
        assert_eq!(
            job.hear("go ahead".into(), Some(running), true),
            VoiceJobAction::PassToChat
        );
    }

    #[test]
    fn a_plan_can_be_dropped_by_voice() {
        let job = working();
        let ready = plan(
            PlanState::AwaitingApproval,
            two_tasks(TaskStatus::Ready, TaskStatus::Ready),
        );
        job.observe(Some(ready.clone()));
        assert!(matches!(
            job.hear("scrap it".into(), Some(ready.clone()), false),
            VoiceJobAction::Discard { .. }
        ));
        // If the discard failed, the plan still waits and the job is on.
        assert_eq!(job.phase(), VoiceJobPhase::Working);
        assert!(matches!(
            job.hear("scrap it".into(), Some(ready), false),
            VoiceJobAction::Discard { .. }
        ));
        let mut dropped = plan(
            PlanState::Discarded,
            two_tasks(TaskStatus::Ready, TaskStatus::Ready),
        );
        dropped.reason = None;
        assert!(job.observe(Some(dropped)).is_empty());
        assert_eq!(job.phase(), VoiceJobPhase::Idle);
    }

    #[test]
    fn another_projects_plan_is_left_alone() {
        let job = working();
        let mut other = plan(
            PlanState::AwaitingApproval,
            two_tasks(TaskStatus::Ready, TaskStatus::Ready),
        );
        other.id = "p9".into();
        other.request = "make a snake game".into();
        // Not read out, and not approved, dropped or answered by voice.
        assert!(job.observe(Some(other.clone())).is_empty());
        let VoiceJobAction::Say { text } = job.hear("go ahead".into(), Some(other.clone()), false)
        else {
            panic!()
        };
        assert!(text.contains("Open prime checker there"), "{text}");
        assert!(matches!(
            job.hear("scrap it".into(), Some(other.clone()), false),
            VoiceJobAction::Say { .. }
        ));
        // Stop still works.
        assert!(matches!(
            job.hear("stop Bonsai".into(), Some(other.clone()), false),
            VoiceJobAction::Stop { .. }
        ));
        // Its own plan, once seen, stays the job's plan.
        let ready = plan(
            PlanState::AwaitingApproval,
            two_tasks(TaskStatus::Ready, TaskStatus::Ready),
        );
        assert_eq!(job.observe(Some(ready.clone())).len(), 1);
        other.request = "write a prime checker".into();
        assert!(job.observe(Some(other.clone())).is_empty());
        assert!(matches!(
            job.hear("go ahead".into(), Some(ready), false),
            VoiceJobAction::Approve { .. }
        ));
    }

    #[test]
    fn another_project_with_the_same_request_is_not_the_job() {
        let job = working();
        job.open_project(Some("prime-checker-old".into()));
        let ready = plan(
            PlanState::AwaitingApproval,
            two_tasks(TaskStatus::Ready, TaskStatus::Ready),
        );
        // Same request, but before Talk has seen its own plan the screen
        // moved to another project: not adopted, not approved.
        assert!(job.observe(Some(ready.clone())).is_empty());
        assert!(matches!(
            job.hear("go ahead".into(), Some(ready.clone()), false),
            VoiceJobAction::Say { .. }
        ));
        job.open_project(Some("prime-checker".into()));
        assert_eq!(job.observe(Some(ready.clone())).len(), 1);
        assert!(matches!(
            job.hear("go ahead".into(), Some(ready), false),
            VoiceJobAction::Approve { .. }
        ));
    }

    #[test]
    fn stop_leaves_another_open_project_alone() {
        let job = working();
        job.open_project(Some("snake-game".into()));
        let VoiceJobAction::Say { text } = job.hear("stop Bonsai".into(), None, false) else {
            panic!()
        };
        assert!(text.contains("Open prime checker there"), "{text}");
        job.open_project(Some("prime-checker".into()));
        assert!(matches!(
            job.hear("stop Bonsai".into(), None, false),
            VoiceJobAction::Stop { .. }
        ));
    }

    #[test]
    fn an_answer_only_goes_to_the_question_it_was_for() {
        let job = working();
        let mut blocked = plan(
            PlanState::Blocked,
            two_tasks(TaskStatus::Failed, TaskStatus::Ready),
        );
        blocked.question = Some("Pounds or pence?".into());
        job.observe(Some(blocked.clone()));
        job.hear("Pounds".into(), Some(blocked.clone()), false);
        assert_eq!(job.phase(), VoiceJobPhase::ConfirmingAnswer);
        // Answered on the Bonsai screen, and a new question came up.
        blocked.question = Some("Round up or down?".into());
        assert_eq!(
            job.hear("yes".into(), Some(blocked.clone()), false),
            VoiceJobAction::Say {
                text: "Bonsai has a new question, so I didn't send that. Round up or down?".into()
            }
        );
        assert_eq!(job.phase(), VoiceJobPhase::Working);
        // Answered on screen, then asked again in the same words on a later
        // try: still not this answer's question.
        job.hear("Up".into(), Some(blocked.clone()), false);
        let mut again = blocked.clone();
        again.tasks[0].recoveries += 1;
        assert!(matches!(
            job.hear("yes".into(), Some(again), false),
            VoiceJobAction::Say { .. }
        ));
        // The same question still waiting: the answer goes.
        job.hear("Up".into(), Some(blocked.clone()), false);
        assert!(matches!(
            job.hear("yes".into(), Some(blocked), false),
            VoiceJobAction::Answer { .. }
        ));
    }

    #[test]
    fn ending_talk_forgets_only_what_waits_for_a_yes() {
        let job = VoiceJob::default();
        job.hear("Bonsai, write a prime checker".into(), None, false);
        job.forget_unconfirmed();
        assert_eq!(job.phase(), VoiceJobPhase::Idle);
        assert_eq!(
            job.hear("yes".into(), None, false),
            VoiceJobAction::PassToChat
        );

        let job = working();
        let mut blocked = plan(
            PlanState::Blocked,
            two_tasks(TaskStatus::Failed, TaskStatus::Ready),
        );
        blocked.question = Some("Pounds or pence?".into());
        job.observe(Some(blocked.clone()));
        job.hear("Pounds".into(), Some(blocked), false);
        assert_eq!(job.phase(), VoiceJobPhase::ConfirmingAnswer);
        job.forget_unconfirmed();
        assert_eq!(job.phase(), VoiceJobPhase::Working);
    }

    #[test]
    fn phrases_inside_other_words_are_not_commands() {
        assert!(!is_stop("don't stop Bonsai"));
        assert!(!is_stop("Do not stop the job"));
        assert!(is_stop("No, stop Bonsai."));
        assert!(!is_status_question("Use a progress bar"));
        assert!(is_status_question("Progress?"));
        assert!(is_status_question("How's it going?"));
        // A letter that changes length when lowercased can't break the
        // hand-over.
        assert_eq!(
            handover("İ Bonsai—write a game").as_deref(),
            Some("write a game")
        );
        assert_eq!(
            handover("İstanbul: Bonsai, write a game").as_deref(),
            Some("write a game")
        );
    }

    #[test]
    fn a_finished_job_can_be_asked_about_again() {
        let job = working();
        let done = plan(
            PlanState::Completed,
            two_tasks(TaskStatus::Completed, TaskStatus::Completed),
        );
        job.observe(Some(plan(
            PlanState::Running,
            two_tasks(TaskStatus::Running, TaskStatus::Ready),
        )));
        assert_eq!(job.observe(Some(done.clone())).len(), 3);
        assert_eq!(job.phase(), VoiceJobPhase::Idle);
        let VoiceJobAction::Say { text } = job.hear("how's it going".into(), Some(done), false)
        else {
            panic!()
        };
        assert!(text.starts_with("Bonsai has finished"), "{text}");
    }

    #[test]
    fn progress_is_spoken_once_per_change() {
        let job = working();
        job.observe(Some(plan(
            PlanState::AwaitingApproval,
            two_tasks(TaskStatus::Ready, TaskStatus::Ready),
        )));
        let mut failed = two_tasks(TaskStatus::Failed, TaskStatus::Ready);
        assert_eq!(
            job.observe(Some(plan(PlanState::Running, failed.clone()))),
            vec!["Step 1 failed."]
        );
        failed[0].status = TaskStatus::Running;
        failed[0].recoveries = 1;
        assert_eq!(
            job.observe(Some(plan(PlanState::Running, failed))),
            vec!["Bonsai is trying another way on step 1."]
        );
        assert_eq!(
            job.observe(Some(plan(
                PlanState::Running,
                two_tasks(TaskStatus::Completed, TaskStatus::Running)
            ))),
            vec!["Step 1 passed: Write primes.py with is_prime(n)."]
        );
        let mut done = plan(
            PlanState::Completed,
            two_tasks(TaskStatus::Completed, TaskStatus::Completed),
        );
        done.reason = Some("Ran 4 tests: OK".into());
        assert_eq!(
            job.observe(Some(done)),
            vec![
                "Step 2 passed: Write test_primes.py and run it.",
                "Bonsai has finished: all 2 steps passed. Ran 4 tests: OK. The project is in Python Lab, called prime checker."
            ]
        );
        assert_eq!(job.phase(), VoiceJobPhase::Idle);
    }

    #[test]
    fn a_question_is_answered_after_a_read_back() {
        let job = working();
        let mut blocked = plan(
            PlanState::Blocked,
            two_tasks(TaskStatus::Failed, TaskStatus::Ready),
        );
        blocked.question = Some("Should amounts be in pounds or pence?".into());
        let lines = job.observe(Some(blocked.clone()));
        assert_eq!(
            lines.last().map(String::as_str),
            Some("Bonsai needs your answer: Should amounts be in pounds or pence?")
        );
        assert_eq!(
            job.hear(
                "Pounds, with two decimals.".into(),
                Some(blocked.clone()),
                false
            ),
            VoiceJobAction::Say {
                text: "I'll tell Bonsai: Pounds, with two decimals. Okay?".into()
            }
        );
        assert_eq!(
            job.hear("yes".into(), Some(blocked), false),
            VoiceJobAction::Answer {
                answer: "Pounds, with two decimals.".into(),
                say: "Okay, I've told Bonsai.".into()
            }
        );
    }

    #[test]
    fn stop_wins_over_an_answer_waiting_for_its_read_back() {
        let job = working();
        let mut blocked = plan(
            PlanState::Blocked,
            two_tasks(TaskStatus::Failed, TaskStatus::Ready),
        );
        blocked.question = Some("Pounds or pence?".into());
        job.observe(Some(blocked.clone()));
        assert!(matches!(
            job.hear("Pounds".into(), Some(blocked.clone()), false),
            VoiceJobAction::Say { .. }
        ));
        assert_eq!(job.phase(), VoiceJobPhase::ConfirmingAnswer);
        assert!(matches!(
            job.hear("no, stop Bonsai".into(), Some(blocked), false),
            VoiceJobAction::Stop { .. }
        ));
        assert_eq!(job.phase(), VoiceJobPhase::Working);
    }

    #[test]
    fn stop_and_status_work_while_it_runs() {
        let job = working();
        let running = plan(
            PlanState::Running,
            two_tasks(TaskStatus::Completed, TaskStatus::Running),
        );
        assert_eq!(
            job.hear("How's it going?".into(), Some(running.clone()), true),
            VoiceJobAction::Say {
                text: "1 of 2 steps done. It's on step 2: Write test_primes.py and run it.".into()
            }
        );
        assert!(matches!(
            job.hear("okay stop Bonsai now".into(), Some(running.clone()), true),
            VoiceJobAction::Stop { .. }
        ));
        assert_eq!(
            job.observe(Some(plan(
                PlanState::Stopped,
                two_tasks(TaskStatus::Completed, TaskStatus::Stopped)
            ))),
            vec!["Bonsai has stopped."]
        );
        assert_eq!(job.phase(), VoiceJobPhase::Idle);
    }

    #[test]
    fn a_busy_harness_is_not_handed_a_second_job() {
        let job = VoiceJob::default();
        let running = plan(
            PlanState::Running,
            two_tasks(TaskStatus::Running, TaskStatus::Ready),
        );
        assert!(matches!(
            job.hear("Bonsai, write a game".into(), Some(running.clone()), true),
            VoiceJobAction::Say { .. }
        ));
        assert_eq!(job.phase(), VoiceJobPhase::Idle);
        // Plans it didn't start aren't narrated.
        assert!(job.observe(Some(running)).is_empty());
    }
}
