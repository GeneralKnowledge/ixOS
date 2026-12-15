use std::sync::Mutex;

use super::*;
use crate::harness::python_lab::testing::{has_python, LocalPython};
use run::{answer_grammar, parse_answer, parse_opinion, parse_plan, plan_grammar};
use triage::{kind_of, triage as read};

fn reasoner(python: bool) -> (tempfile::TempDir, Arc<BonsaiReasoner>) {
    let dir = tempfile::tempdir().unwrap();
    let host: Option<Arc<dyn PythonHost>> = if python {
        Some(Arc::new(LocalPython))
    } else {
        None
    };
    let r = BonsaiReasoner::new(host, dir.path().display().to_string());
    (dir, r)
}

fn wait(r: &BonsaiReasoner) -> ReasonerSnapshot {
    for _ in 0..3000 {
        let s = r.snapshot();
        if !s.running {
            return s;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the run never ended");
}

fn titles(s: &ReasonerSnapshot) -> Vec<(ReasonerStepKind, ReasonerStepState)> {
    s.steps.iter().map(|s| (s.kind, s.state)).collect()
}

#[test]
fn kinds_and_effort_from_the_words() {
    assert_eq!(
        kind_of("A shop sells pencils at 3 for 45p. How much do 14 pencils cost?"),
        ReasonerTaskKind::Maths
    );
    assert_eq!(
        kind_of("Write a Python function that reverses a list"),
        ReasonerTaskKind::Code
    );
    assert_eq!(
        kind_of("Ana, Ben and Cy each own one pet. Who owns the fish?"),
        ReasonerTaskKind::Logic
    );
    assert_eq!(
        kind_of("Write exactly three bullet points, each under 12 words"),
        ReasonerTaskKind::Instructions
    );
    assert_eq!(
        kind_of("What is the chemical symbol for tungsten?"),
        ReasonerTaskKind::Knowledge
    );
    let auto = ReasonerSettings::default();
    assert_eq!(
        read("What is the chemical symbol for tungsten?", &auto).effort,
        ReasonerEffort::Quick
    );
    assert_eq!(
        read(
            "A shop sells pencils at 3 for 45p. How much do 14 pencils cost?",
            &auto
        )
        .effort,
        ReasonerEffort::Careful
    );
    let chosen = ReasonerSettings {
        effort: ReasonerEffort::Thorough,
        ..auto
    };
    assert_eq!(
        read("What is 2 + 2?", &chosen).effort,
        ReasonerEffort::Thorough
    );
}

#[test]
fn grammars_and_parsers_agree_on_shapes() {
    assert!(plan_grammar().starts_with("root ::="));
    assert!(answer_grammar(true).contains("new_approach"));
    assert!(!answer_grammar(false).contains("new_approach"));
    assert_eq!(
        parse_plan("{\"steps\": [\"a\", \"b\"]}").unwrap(),
        vec!["a", "b"]
    );
    assert!(parse_plan("{\"steps\": []}").is_err());
    let a = parse_answer("Sure: {\"move\": \"answer\", \"work\": \"w\", \"answer\": \"4\", \"confidence\": \"high\", \"check\": \"print(4)\"} done").unwrap();
    assert_eq!((a.answer.as_str(), a.check.as_str()), ("4", "print(4)"));
    assert!(parse_answer("{\"move\": \"answer\", \"answer\": \"\"}").is_err());
    assert_eq!(
        parse_answer("{\"move\": \"cannot_solve\", \"answer\": \"\"}")
            .unwrap()
            .moved,
        "cannot_solve"
    );
    assert_eq!(
        parse_opinion("{\"found\": false, \"problem\": \"\"}").unwrap(),
        (false, String::new())
    );
}

#[test]
fn settings_are_kept_between_launches() {
    let (dir, r) = reasoner(false);
    let mut s = r.settings();
    assert_eq!(s, ReasonerSettings::default());
    s.thinking = true;
    s.thinking_tokens = 99_999;
    r.set_settings(s).unwrap();
    let again = BonsaiReasoner::new(None, dir.path().display().to_string());
    assert!(again.settings().thinking);
    assert_eq!(again.settings().thinking_tokens, settings::THINKING_MAX);
}

#[test]
fn scripted_check_catches_a_slip_and_the_fix_passes() {
    if !has_python() {
        return;
    }
    let (_dir, r) = reasoner(true);
    r.start_scripted("maths-age".into()).unwrap();
    let s = wait(&r);
    let result = s.result.clone().unwrap();
    assert_eq!(
        result.outcome,
        ReasonerOutcome::Checked,
        "{}",
        r.transcript()
    );
    assert_eq!(result.answer, "36");
    assert_eq!(result.matches_expected, Some(true));
    assert_eq!(result.model_calls, 4);
    use ReasonerStepKind::*;
    use ReasonerStepState::*;
    assert_eq!(
        titles(&s),
        vec![
            (Read, Done),
            (Contract, Done),
            (Tool, Done),
            (Plan, Done),
            (Answer, Done),
            (Check, Failed),
            (Fix, Done),
            (Check, Passed),
            (Decide, Done)
        ]
    );
    let failed = &s.steps[5];
    assert!(failed.title.contains("printed \"36\""), "{}", failed.title);
    let memory = s.memory.unwrap();
    assert!(
        memory.contains("UNRESOLVED:\n- Attempt 1 said 24"),
        "{memory}"
    );
    assert!(memory.contains("ESTABLISHED:\n- Attempt 1: 36"), "{memory}");
    assert_eq!(s.history.len(), 1);
}

#[test]
fn every_scripted_sample_is_right() {
    if !has_python() {
        return;
    }
    for sample in samples::all() {
        let (_dir, r) = reasoner(true);
        r.use_facts(london_midsummer());
        r.start_scripted(sample.id.into()).unwrap();
        let s = wait(&r);
        let result = s.result.unwrap();
        assert_eq!(
            result.matches_expected,
            Some(true),
            "{}: {}",
            sample.id,
            r.transcript()
        );
        let expected = match sample.id {
            "fact-tungsten" => ReasonerOutcome::Unchecked,
            id if id.starts_with("phone-") => ReasonerOutcome::FromPhone,
            _ => ReasonerOutcome::Checked,
        };
        assert_eq!(
            result.outcome,
            expected,
            "{}: {}",
            sample.id,
            r.transcript()
        );
    }
}

#[test]
fn without_python_answers_are_unchecked_not_passed() {
    let (_dir, r) = reasoner(false);
    r.start_scripted("maths-pencils".into()).unwrap();
    let s = wait(&r);
    assert!(!s.steps.iter().any(|s| s.kind == ReasonerStepKind::Check));
    assert_eq!(s.result.unwrap().outcome, ReasonerOutcome::Unchecked);
}

/// How a model was asked: grammar, prefix, the last message.
type Asked = (Option<String>, Option<String>, String);

/// A model that answers from a list and remembers how it was asked.
struct Recording {
    answers: Mutex<Vec<String>>,
    asked: Mutex<Vec<Asked>>,
}

impl Recording {
    fn new(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().rev().map(|s| s.to_string()).collect()),
            asked: Mutex::new(Vec::new()),
        })
    }
}

impl Thinker for Recording {
    fn describe(&self) -> ModelInfo {
        ModelInfo {
            id: "recording".into(),
            name: "Recording".into(),
            available: true,
            unavailable_reason: None,
            context_tokens: 4096,
        }
    }

    fn generate(
        &self,
        request: ChatRequest,
        grammar: Option<&str>,
        prefix: Option<&str>,
        out: Arc<dyn TextOut>,
    ) -> Result<(), AiError> {
        let last = request
            .messages
            .last()
            .map(|m| m.content.clone())
            .unwrap_or_default();
        lock(&self.asked).push((
            grammar.map(str::to_string),
            prefix.map(str::to_string),
            last,
        ));
        let answer = lock(&self.answers).pop().unwrap_or_default();
        out.push(&answer);
        Ok(())
    }
}

fn run_with(
    thinker: Arc<Recording>,
    settings: ReasonerSettings,
    python: bool,
    question: &str,
) -> (ReasonerSnapshot, Arc<Recording>) {
    let (_dir, r) = reasoner(python);
    // These tests are about the other steps; tools have their own.
    r.set_settings(ReasonerSettings {
        use_tools: false,
        ..settings
    })
    .unwrap();
    r.begin(
        Arc::clone(&thinker) as Arc<dyn Thinker>,
        question.into(),
        None,
        false,
    )
    .unwrap();
    (wait(&r), thinker)
}

#[test]
fn thinking_comes_first_and_is_handed_to_the_answer() {
    let model = Recording::new(&[
        "The symbol comes from wolfram.</think>",
        "{\"move\": \"answer\", \"work\": \"\", \"answer\": \"W\", \"confidence\": \"high\", \"check\": \"\"}",
    ]);
    let settings = ReasonerSettings {
        thinking: true,
        effort: ReasonerEffort::Quick,
        ..ReasonerSettings::default()
    };
    let (s, model) = run_with(
        model,
        settings,
        false,
        "What is the chemical symbol for tungsten?",
    );
    let asked = lock(&model.asked).clone();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].0, None, "thinking has no grammar");
    assert_eq!(asked[0].1.as_deref(), Some("<think>\n"));
    assert!(asked[1].0.is_some(), "the answer has a grammar");
    assert_eq!(
        asked[1].1.as_deref(),
        Some("<think>\nThe symbol comes from wolfram.\n</think>\n\n")
    );
    assert_eq!(s.steps[1].kind, ReasonerStepKind::Contract);
    assert_eq!(s.steps[2].kind, ReasonerStepKind::Think);
    assert_eq!(s.result.unwrap().answer, "W");
}

#[test]
fn auto_raises_the_effort_when_the_check_fails() {
    if !has_python() {
        return;
    }
    let wrong = "{\"move\": \"answer\", \"work\": \"\", \"answer\": \"20\", \"confidence\": \"medium\", \"check\": \"print(7 * 3)\"}";
    let right = "{\"move\": \"answer\", \"work\": \"\", \"answer\": \"21\", \"confidence\": \"high\", \"check\": \"print(7 * 3)\"}";
    let model = Recording::new(&[
        "{\"steps\": [\"Multiply 7 by 3.\"]}",
        wrong, // attempt 1
        wrong, // its fix, still wrong
        right, // attempt 2, after raising the effort
    ]);
    let (s, model) = run_with(
        model,
        ReasonerSettings::default(),
        true,
        "How many legs do 7 tripods have in total if each has 3?",
    );
    let kinds: Vec<_> = s.steps.iter().map(|s| s.kind).collect();
    assert!(kinds.contains(&ReasonerStepKind::Escalate), "{kinds:?}");
    assert_eq!(s.effort, Some(ReasonerEffort::Thorough));
    let result = s.result.unwrap();
    assert_eq!(
        (result.answer.as_str(), result.outcome),
        ("21", ReasonerOutcome::Checked)
    );
    // The second attempt was given the working memory, not the history.
    let asked = lock(&model.asked).clone();
    assert!(
        asked[3].2.contains("What has happened so far:\nOBJECTIVE:"),
        "{}",
        asked[3].2
    );
    assert!(asked[3].2.contains("Attempt 1 said 20"), "{}", asked[3].2);
}

#[test]
fn a_second_opinion_can_change_an_unchecked_answer() {
    let model = Recording::new(&[
        "{\"steps\": [\"Recall it.\"]}",
        "{\"move\": \"answer\", \"work\": \"\", \"answer\": \"Sydney\", \"confidence\": \"medium\", \"check\": \"\"}",
        "{\"move\": \"answer\", \"work\": \"\", \"answer\": \"Sydney\", \"confidence\": \"medium\", \"check\": \"\"}",
        "{\"found\": true, \"problem\": \"Sydney is the largest city, not the capital.\"}",
        "{\"move\": \"answer\", \"work\": \"The reviewer is right.\", \"answer\": \"Canberra\", \"confidence\": \"high\", \"check\": \"\"}",
    ]);
    let settings = ReasonerSettings {
        effort: ReasonerEffort::Thorough,
        ..ReasonerSettings::default()
    };
    let (s, _) = run_with(model, settings, false, "Name the city that is the seat of Australia's federal government, considering every state and territory.");
    let kinds: Vec<_> = s.steps.iter().map(|s| s.kind).collect();
    // Two attempts agreed, so the third wasn't needed.
    assert_eq!(
        kinds
            .iter()
            .filter(|k| **k == ReasonerStepKind::Answer)
            .count(),
        2,
        "{kinds:?}"
    );
    assert!(kinds.contains(&ReasonerStepKind::SecondOpinion));
    assert_eq!(s.result.unwrap().answer, "Canberra");
}

#[test]
fn saying_it_cannot_solve_ends_unsure_not_invented() {
    let model = Recording::new(&[
        "{\"move\": \"cannot_solve\", \"work\": \"The question doesn't say which year.\", \"answer\": \"\", \"confidence\": \"low\", \"check\": \"\"}",
    ]);
    let settings = ReasonerSettings {
        effort: ReasonerEffort::Quick,
        ..ReasonerSettings::default()
    };
    let (s, _) = run_with(model, settings, false, "Who won it?");
    let result = s.result.unwrap();
    assert_eq!(result.outcome, ReasonerOutcome::Unsure);
    assert!(result.explanation.contains("rather than guess"));
}

#[test]
fn stop_ends_the_run_as_stopped() {
    struct Slow;
    impl Thinker for Slow {
        fn describe(&self) -> ModelInfo {
            ModelInfo {
                id: "slow".into(),
                name: "Slow".into(),
                available: true,
                unavailable_reason: None,
                context_tokens: 4096,
            }
        }
        fn generate(
            &self,
            _: ChatRequest,
            _: Option<&str>,
            _: Option<&str>,
            out: Arc<dyn TextOut>,
        ) -> Result<(), AiError> {
            while out.push("x") {
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(())
        }
    }
    let (_dir, r) = reasoner(false);
    r.begin(
        Arc::new(Slow),
        "What is 6 times 7, in total?".into(),
        None,
        false,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(30));
    assert!(r.snapshot().running);
    r.stop();
    let s = wait(&r);
    assert_eq!(s.result.unwrap().outcome, ReasonerOutcome::Stopped);
    assert!(s
        .steps
        .iter()
        .any(|s| s.state == ReasonerStepState::Stopped));
}

/// London at 12:00 BST on 21 June 2024.
struct FixedFacts;

impl tools::Facts for FixedFacts {
    fn now(&self) -> (i64, i32, String) {
        (
            tools::days_from_civil(2024, 6, 21) * 86_400_000 + 11 * 3_600_000,
            60,
            "Europe/London".into(),
        )
    }
    fn place(&self) -> Result<tools::Place, String> {
        Ok(tools::Place {
            latitude: 51.5074,
            longitude: -0.1278,
            accuracy_m: 1000.0,
        })
    }
}

fn london_midsummer() -> Arc<dyn tools::Facts> {
    Arc::new(FixedFacts)
}

#[test]
fn sunset_comes_from_the_phone_not_a_guess() {
    let (_dir, r) = reasoner(false);
    r.use_facts(london_midsummer());
    r.start_scripted("phone-sunset".into()).unwrap();
    let s = wait(&r);
    let result = s.result.clone().unwrap();
    assert_eq!(
        result.outcome,
        ReasonerOutcome::FromPhone,
        "{}",
        r.transcript()
    );
    assert!(result.answer.contains("21:2"), "{}", result.answer);
    assert_eq!(result.matches_expected, Some(true));
    assert_eq!(s.kind, Some(ReasonerTaskKind::Phone));
    let tool = s
        .steps
        .iter()
        .find(|s| s.title.starts_with("The phone says"))
        .unwrap();
    assert!(tool.title.contains("sunset: 21:2"), "{}", tool.title);
}

#[test]
fn a_model_that_picks_no_tool_for_the_time_is_nudged_once() {
    let model = Recording::new(&[
        "{\"tool\": \"none\", \"input\": \"\"}",
        "{\"tool\": \"clock\", \"input\": \"\"}",
        "{\"move\": \"answer\", \"work\": \"\", \"answer\": \"It is 12:00.\", \"confidence\": \"high\", \"check\": \"\"}",
    ]);
    let (_dir, r) = reasoner(false);
    r.use_facts(london_midsummer());
    r.begin(
        Arc::clone(&model) as Arc<dyn Thinker>,
        "What time is it?".into(),
        None,
        false,
    )
    .unwrap();
    let s = wait(&r);
    let asked = lock(&model.asked).clone();
    assert!(asked[1].2.contains("use the clock tool"), "{}", asked[1].2);
    assert!(asked[2].2.contains("time: 12:00"), "{}", asked[2].2);
    assert_eq!(s.result.unwrap().outcome, ReasonerOutcome::FromPhone);
}

#[test]
fn the_calculator_does_the_arithmetic() {
    if !has_python() {
        return;
    }
    let (_dir, r) = reasoner(true);
    r.start_scripted("maths-percent".into()).unwrap();
    let s = wait(&r);
    let result = s.result.clone().unwrap();
    assert_eq!(
        (result.answer.as_str(), result.outcome),
        ("409.5", ReasonerOutcome::Checked),
        "{}",
        r.transcript()
    );
    assert!(
        s.steps
            .iter()
            .any(|s| s.title == "The phone says: result: 409.5"),
        "{}",
        r.transcript()
    );
}
