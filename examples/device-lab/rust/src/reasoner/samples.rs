//! Sample questions with known answers, one or two of each kind, so a
//! setting can be tried on the phone and the run says whether it got the
//! answer right. They are our own, not benchmark items. Each has Scripted
//! answers that drive every step with no model, to prove the plumbing on
//! the phone first.

use serde_json::json;

use super::triage::CheckMode;

/// How a sample's answer is judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Expected {
    /// The answer must say this (numbers compared as numbers).
    Value(&'static str),
    /// These Python asserts must pass, run like the matching check.
    Tests(CheckMode, &'static str),
    /// What the phone's tool says (tool, key), its first word in the answer.
    Fact(&'static str, &'static str),
}

pub(crate) struct Sample {
    pub id: &'static str,
    pub title: &'static str,
    pub question: &'static str,
    pub expected: Expected,
    /// The Scripted model's answers, in the order a Careful run asks.
    pub scripted: Vec<String>,
}

fn answer(work: &str, answer: &str, confidence: &str, check: &str) -> String {
    json!({"move": "answer", "work": work, "answer": answer, "confidence": confidence, "check": check}).to_string()
}

fn tool(name: &str, input: &str) -> String {
    json!({"tool": name, "input": input}).to_string()
}

fn none() -> String {
    tool("none", "")
}

fn plan(steps: &[&str]) -> String {
    json!({ "steps": steps }).to_string()
}

const AGE_CHECK: &str = "for d in range(1, 100):\n    if 3 * d + 12 == 2 * (d + 12):\n        print(3 * d)\n        break";

const PETS_CHECK: &str = "from itertools import permutations\nnames = ['Ana', 'Ben', 'Cy']\nfor pets in permutations(['cat', 'dog', 'fish']):\n    owns = dict(zip(names, pets))\n    if owns['Ana'] != 'dog' and owns['Ben'] not in ('dog', 'fish'):\n        print([n for n in names if owns[n] == 'fish'][0])";

const PALINDROME: &str = "def is_palindrome(s):\n    cleaned = [c.lower() for c in s if c.isalnum()]\n    return cleaned == cleaned[::-1]";

const BULLETS: &str = "- It restores energy for the day ahead.\n- Rest helps memory and learning.\n- Good nights lower stress and lift mood.";

const BULLET_RULES: &str = "lines = [l for l in answer.splitlines() if l.strip()]\nassert len(lines) == 3, f'{len(lines)} bullets, not 3'\nfor l in lines:\n    assert l.lstrip().startswith(('-', '*', '•')), f'not a bullet: {l}'\n    words = l.lstrip('-*• ').split()\n    assert len(words) < 12, f'{len(words)} words: {l}'\n    assert words[0].lower().strip('.,:') != 'sleep', f'starts with Sleep: {l}'";

pub(crate) fn all() -> Vec<Sample> {
    vec![
        Sample {
            id: "maths-age",
            title: "Maths: ages",
            question: "Tom is 3 times as old as his daughter. In 12 years he will be twice as old as her. How old is Tom now?",
            expected: Expected::Value("36"),
            scripted: vec![
                none(),
                plan(&[
                    "Let the daughter's age be d, so Tom is 3d.",
                    "In 12 years: 3d + 12 = 2(d + 12).",
                    "Solve for d, then Tom's age is 3d.",
                ]),
                // A slip on purpose: the check must catch it and the fix
                // must use what the check found.
                answer("3d + 12 = 2d + 24, so d = 12 and Tom is 2d = 24.", "24", "medium", AGE_CHECK),
                answer("d = 12, and Tom is 3d, not 2d, so Tom is 36. In 12 years: 48 = 2 x 24, which works.", "36", "high", AGE_CHECK),
            ],
        },
        Sample {
            id: "maths-pencils",
            title: "Maths: pencils",
            question: "A shop sells pencils at 3 for 45p. How much do 14 pencils cost, in pence?",
            expected: Expected::Value("210"),
            scripted: vec![
                tool("calculate", "14 * 45 / 3"),
                plan(&["Find the price of one pencil: 45 / 3.", "Multiply by 14."]),
                answer("The calculator says 14 x 45 / 3 = 210.", "210", "high", ""),
            ],
        },
        Sample {
            id: "logic-pets",
            title: "Logic: pets",
            question: "Ana, Ben and Cy each own one pet: a cat, a dog or a fish. Ana doesn't own the dog. Ben owns neither the dog nor the fish. Who owns the fish?",
            expected: Expected::Value("Ana"),
            scripted: vec![
                none(),
                plan(&["Ben can only own the cat.", "Ana doesn't own the dog, so she owns the fish.", "Cy owns the dog."]),
                answer("Ben owns neither the dog nor the fish, so the cat. Ana can't own the dog, so the fish; Cy has the dog.", "Ana", "high", PETS_CHECK),
            ],
        },
        Sample {
            id: "code-palindrome",
            title: "Code: palindrome",
            question: "Write a Python function is_palindrome(s) that says whether s reads the same backwards, ignoring case, spaces and punctuation.",
            expected: Expected::Tests(
                CheckMode::Tests,
                "assert is_palindrome('A man, a plan, a canal: Panama')\nassert not is_palindrome('hello')\nassert is_palindrome('')\nassert is_palindrome('No lemon, no melon')",
            ),
            scripted: vec![
                plan(&["Keep only letters and digits, in lower case.", "Compare the result with its reverse.", "Test with a sentence palindrome and a non-palindrome."]),
                answer(
                    "Filter to alphanumerics, lower-case them, compare with the reverse.",
                    PALINDROME,
                    "high",
                    "assert is_palindrome('Was it a car or a cat I saw?')\nassert not is_palindrome('abc')",
                ),
            ],
        },
        Sample {
            id: "rules-bullets",
            title: "Instructions: three bullets",
            question: "Write exactly three bullet points about why sleep matters. Each must be under 12 words, and no bullet may start with the word Sleep.",
            expected: Expected::Tests(CheckMode::Constraints, BULLET_RULES),
            scripted: vec![
                plan(&["Write three short reasons.", "Count the words in each.", "Make sure none starts with Sleep."]),
                answer("Three reasons, each short, none starting with Sleep.", BULLETS, "high", BULLET_RULES),
            ],
        },
        Sample {
            id: "fact-tungsten",
            title: "Fact: tungsten",
            question: "What is the chemical symbol for tungsten?",
            expected: Expected::Value("W"),
            scripted: vec![
                none(),
                plan(&["Recall the symbol; it comes from its other name, wolfram."]),
                answer("Tungsten is also called wolfram, hence W.", "W", "high", ""),
            ],
        },
        Sample {
            id: "maths-percent",
            title: "Maths: a percentage (calculator)",
            question: "What is 17.5% of 2,340?",
            expected: Expected::Value("409.5"),
            scripted: vec![
                tool("calculate", "2340 * 17.5 / 100"),
                plan(&["Use the calculator: 2340 x 17.5 / 100."]),
                answer("The calculator gives 409.5.", "409.5", "high", ""),
            ],
        },
        Sample {
            id: "phone-sunset",
            title: "Here and now: sunset",
            question: "When is sunset today where I am?",
            expected: Expected::Fact("sun", "sunset"),
            scripted: vec![
                tool("sun", "today"),
                plan(&["Read the sunset time the phone worked out."]),
                answer("The phone worked it out from where it is and today's date.", "Sunset today is at {fact:sunset}.", "high", ""),
            ],
        },
        Sample {
            id: "phone-day",
            title: "Here and now: the day",
            question: "What day of the week is it today?",
            expected: Expected::Fact("clock", "date"),
            scripted: vec![
                tool("clock", ""),
                plan(&["Read the date from the phone's clock."]),
                answer("From the phone's clock.", "Today is {fact:date}.", "high", ""),
            ],
        },
    ]
}

pub(crate) fn find(id: &str) -> Option<Sample> {
    all().into_iter().find(|s| s.id == id)
}
