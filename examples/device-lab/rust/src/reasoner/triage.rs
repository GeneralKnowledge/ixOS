//! Reading the question: what kind of task it is, how much work it gets,
//! and the short contract the model works to. All of it is plain rules, so
//! it costs no model time and the screen can say why it chose what it did.

use super::settings::{ReasonerEffort, ReasonerSettings};

/// What kind of task a question is, which decides its contract and how its
/// answer can be checked.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasonerTaskKind {
    Maths,
    Code,
    Logic,
    Instructions,
    Knowledge,
    /// About now or here: the time, the date, where the phone is, the sun.
    /// The phone knows; the model mustn't guess.
    Phone,
    General,
}

impl ReasonerTaskKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Maths => "maths",
            Self::Code => "code",
            Self::Logic => "logic",
            Self::Instructions => "following instructions",
            Self::Knowledge => "a fact",
            Self::Phone => "something the phone knows (now, here)",
            Self::General => "general",
        }
    }

    /// How Python can check an answer of this kind.
    pub(crate) fn check(self) -> CheckMode {
        match self {
            Self::Maths | Self::Logic => CheckMode::Compare,
            Self::Code => CheckMode::Tests,
            Self::Instructions => CheckMode::Constraints,
            Self::Knowledge | Self::Phone | Self::General => CheckMode::None,
        }
    }
}

/// How an answer is checked in Python.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckMode {
    /// The model's check works the result out again on its own and prints
    /// it; it must equal the answer.
    Compare,
    /// The answer is code; the check is tests (asserts) run after it.
    Tests,
    /// The answer is text, given to the check as `answer`; the check
    /// asserts the question's rules (word counts, a format).
    Constraints,
    /// Nothing Python can check: agreement between attempts and a second
    /// opinion instead.
    None,
}

/// What a run may spend, from the effort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Budget {
    pub effort: ReasonerEffort,
    pub plan: bool,
    /// Independent attempts, each with a different approach.
    pub attempts: u32,
    /// Fixes after a failed check, per attempt.
    pub fixes: u32,
    pub check: bool,
    pub second_opinion: bool,
}

impl Budget {
    pub fn for_effort(effort: ReasonerEffort, settings: &ReasonerSettings) -> Self {
        let (plan, attempts, fixes, check, second) = match effort {
            ReasonerEffort::Quick => (false, 1, 0, false, false),
            ReasonerEffort::Auto | ReasonerEffort::Careful => (true, 1, 1, true, false),
            ReasonerEffort::Thorough => (true, 3, 2, true, true),
        };
        Self {
            effort,
            plan: plan && settings.plan_first,
            attempts,
            fixes,
            check: check && settings.python_checks,
            second_opinion: second && settings.second_opinion,
        }
    }
}

/// The question's kind, and the effort with the reason, for the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Triage {
    pub kind: ReasonerTaskKind,
    pub effort: ReasonerEffort,
    pub why: String,
}

const CODE_WORDS: &[&str] = &[
    "python",
    "function",
    "def ",
    "code",
    "program",
    "script",
    "algorithm",
    "implement",
    "class ",
    "return ",
];
const LOGIC_WORDS: &[&str] = &[
    "puzzle",
    "who owns",
    "who is",
    "each own",
    "each has",
    "neither",
    "exactly one",
    "if and only if",
    "true or false",
    "knights",
    "liars",
    "who sits",
    "which of",
];
const INSTRUCTION_WORDS: &[&str] = &[
    "exactly",
    "at most",
    "at least",
    "bullet",
    "words",
    "sentences",
    "paragraph",
    "do not use",
    "don't use",
    "must not",
    "must start",
    "in json",
    "all capitals",
    "lowercase",
    "title",
];
const MATHS_WORDS: &[&str] = &[
    "how many",
    "how much",
    "calculate",
    "what is the sum",
    "product",
    "percent",
    "%",
    "average",
    "solve",
    "equation",
    "how old",
    "how long",
    "how far",
    "cost",
    "total",
    "remainder",
    "probability",
];
const KNOWLEDGE_WORDS: &[&str] = &[
    "what is the capital",
    "who wrote",
    "who was",
    "when did",
    "when was",
    "where is",
    "chemical symbol",
    "which country",
    "what year",
];

fn count(text: &str, words: &[&str]) -> usize {
    words.iter().filter(|w| text.contains(*w)).count()
}

/// The kind of task, by its words. Code wins when the question asks for
/// code; maths needs numbers as well as maths words.
pub(crate) fn kind_of(question: &str) -> ReasonerTaskKind {
    let text = question.to_lowercase();
    let digits = text.chars().filter(|c| c.is_ascii_digit()).count();
    let code = count(&text, CODE_WORDS);
    let logic = count(&text, LOGIC_WORDS);
    let rules = count(&text, INSTRUCTION_WORDS);
    let maths = count(&text, MATHS_WORDS);
    let knowledge = count(&text, KNOWLEDGE_WORDS);
    if matches!(
        super::tools::suggested(question),
        Some("clock" | "sun" | "location")
    ) {
        return ReasonerTaskKind::Phone;
    }
    if code >= 2 || (code >= 1 && (text.contains("write") || text.contains("fix"))) {
        ReasonerTaskKind::Code
    } else if logic >= 1 && digits < 4 {
        ReasonerTaskKind::Logic
    } else if maths >= 1 && digits >= 1 {
        ReasonerTaskKind::Maths
    } else if rules >= 2 || (rules >= 1 && text.starts_with("write")) {
        ReasonerTaskKind::Instructions
    } else if knowledge >= 1 || (text.len() < 90 && text.ends_with('?')) {
        ReasonerTaskKind::Knowledge
    } else if digits >= 2 && maths >= 1 {
        ReasonerTaskKind::Maths
    } else {
        ReasonerTaskKind::General
    }
}

/// How many separate rules or conditions the question sets, roughly:
/// sentences and clauses that constrain the answer.
fn conditions(question: &str) -> usize {
    let text = question.to_lowercase();
    let sentences = text
        .split(['.', ';', '\n'])
        .filter(|s| s.trim().len() > 3)
        .count();
    let clauses = [" not ", "n't ", " neither ", " each ", " if ", " unless "]
        .iter()
        .map(|w| text.matches(w).count())
        .sum::<usize>();
    sentences + clauses
}

/// Reads the question and chooses the effort: the person's choice when it
/// isn't Auto; otherwise by kind and size.
pub(crate) fn triage(question: &str, settings: &ReasonerSettings) -> Triage {
    let kind = kind_of(question);
    if settings.effort != ReasonerEffort::Auto {
        return Triage {
            kind,
            effort: settings.effort,
            why: "the effort you chose".into(),
        };
    }
    let size = conditions(question);
    let (effort, why) = match kind {
        ReasonerTaskKind::Phone => (
            ReasonerEffort::Quick,
            "the phone knows this; it needs a tool, not thought".to_string(),
        ),
        ReasonerTaskKind::Knowledge if size <= 2 => (
            ReasonerEffort::Quick,
            "a short question of fact".to_string(),
        ),
        ReasonerTaskKind::General if size <= 2 => {
            (ReasonerEffort::Quick, "a short question".to_string())
        }
        ReasonerTaskKind::Logic if size >= 5 => (
            ReasonerEffort::Thorough,
            format!("a logic puzzle with {size} conditions"),
        ),
        _ if size >= 7 => (
            ReasonerEffort::Thorough,
            format!("{size} conditions to keep track of"),
        ),
        ReasonerTaskKind::Knowledge | ReasonerTaskKind::General => (
            ReasonerEffort::Careful,
            "a longer question with several parts".to_string(),
        ),
        _ => (
            ReasonerEffort::Careful,
            format!("{} can be checked", kind.name()),
        ),
    };
    Triage { kind, effort, why }
}

/// The task contract: what outcome is needed, what it may rely on, what a
/// correct answer looks like, and what to do when it can't establish one.
pub(crate) fn contract(kind: ReasonerTaskKind, checks: bool) -> String {
    let (outcome, rely, correct) = match kind {
        ReasonerTaskKind::Maths => (
            "Solve the problem and give the final number.",
            "Only the numbers and facts in the question.",
            "The number answers exactly what was asked, in the units asked for, and putting it back into the question works.",
        ),
        ReasonerTaskKind::Code => (
            "Write Python code that does what the question asks.",
            "Python's standard library only.",
            "The code runs and every requirement in the question has a test that passes.",
        ),
        ReasonerTaskKind::Logic => (
            "Find the answer the conditions force.",
            "Only the conditions given; assume nothing else.",
            "Every condition holds for the answer, and no other answer satisfies all of them.",
        ),
        ReasonerTaskKind::Instructions => (
            "Write exactly what is asked.",
            "The question's own rules.",
            "Every rule in the question (counts, format, words to use or avoid) is met.",
        ),
        ReasonerTaskKind::Knowledge => (
            "Answer the question of fact briefly.",
            "What you know; there are no documents here.",
            "A short, specific answer to exactly what was asked.",
        ),
        ReasonerTaskKind::Phone => (
            "Answer with the phone's own facts.",
            "Only the facts the phone's tools give: never guess a time, a date or a place.",
            "The exact times or values the tools gave, in the phone's local time.",
        ),
        ReasonerTaskKind::General => (
            "Answer the question helpfully and briefly.",
            "What you know and what the question says.",
            "It answers what was asked, separating what is known from what is a guess.",
        ),
    };
    let check = match (kind.check(), checks) {
        (CheckMode::Compare, true) => "\nCheck: write Python that works the result out again on its own from the question and prints only the result. It will be run and compared with your answer.",
        (CheckMode::Tests, true) => "\nCheck: write Python tests (assert statements) for each requirement. They will be run after your code.",
        (CheckMode::Constraints, true) => "\nCheck: write Python asserts about the variable `answer` (your text) for each countable rule. They will be run.",
        _ => "",
    };
    format!(
        "Outcome: {outcome}\nYou may rely on: {rely}\nCorrect looks like: {correct}\nIf you can't establish it: say so in the answer and set confidence to low; never invent one.{check}"
    )
}
