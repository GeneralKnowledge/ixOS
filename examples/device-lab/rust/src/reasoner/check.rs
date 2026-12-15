//! Checking an answer in Python: the model's own calculation or tests,
//! run on the phone with the harness's guard and a time limit. The verdict
//! is the harness's, from what Python printed, never the model's opinion of
//! its own answer.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use crate::harness::python_lab::{guarded_check, printed_failure, PythonHost};

use super::triage::CheckMode;

/// What a check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Python agreed with the answer.
    Passed(String),
    /// Python disagreed or the tests failed: what to tell the model.
    Failed(String),
    /// Nothing to run (no check written, or none possible).
    NotChecked(String),
}

/// Longest output kept from a check.
const OUTPUT_MAX: usize = 600;

fn cut(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= OUTPUT_MAX {
        return text.to_string();
    }
    // cut: a long check output keeps its start and end, marked "(cut)"
    let head: String = text.chars().take(OUTPUT_MAX / 2).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(OUTPUT_MAX / 2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}\n… (cut) …\n{tail}")
}

/// Runs `code` with the guard in `folder`, stopping it after `limit`.
/// Returns (failed, output, timed out).
pub(crate) fn run(
    host: &Arc<dyn PythonHost>,
    folder: &Path,
    code: &str,
    limit: Duration,
) -> (bool, String, bool) {
    let _ = std::fs::create_dir_all(folder);
    let script = guarded_check(folder, code);
    let (done, wait) = mpsc::channel::<()>();
    let watchdog_host = Arc::clone(host);
    let timed_out = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&timed_out);
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout) {
            flag.store(true, Ordering::SeqCst);
            watchdog_host.interrupt();
        }
    });
    let outcome = forge_runtime::block_on(host.run(script));
    let _ = done.send(());
    let _ = watchdog.join();
    match outcome {
        Ok(outcome) => {
            let (failed, text) = printed_failure(&outcome.output);
            (
                failed || !outcome.ok,
                text,
                timed_out.load(Ordering::SeqCst),
            )
        }
        Err(err) => (true, format!("Python is not available: {err}"), false),
    }
}

/// Builds the script for an answer and its check, runs it and decides.
pub(crate) fn check_answer(
    host: &Arc<dyn PythonHost>,
    folder: &Path,
    mode: CheckMode,
    answer: &str,
    check: &str,
    limit: Duration,
) -> Verdict {
    if mode == CheckMode::None {
        return Verdict::NotChecked("Python can't check this kind of answer.".into());
    }
    if check.trim().is_empty() {
        return Verdict::NotChecked("No check was written.".into());
    }
    let script = match mode {
        CheckMode::Compare => check.to_string(),
        CheckMode::Tests => format!(
            "{}\n\n{}\nprint('all tests passed')\n",
            code_of(answer),
            check
        ),
        CheckMode::Constraints => format!(
            "answer = {}\n{}\nprint('all rules met')\n",
            serde_json::to_string(answer).unwrap_or_else(|_| "''".into()),
            check
        ),
        CheckMode::None => unreachable!(),
    };
    let (failed, output, timed_out) = run(host, folder, &script, limit);
    if timed_out {
        return Verdict::Failed(format!(
            "The check was stopped after {} s without finishing.",
            limit.as_secs()
        ));
    }
    let output = cut(&output);
    if failed {
        return Verdict::Failed(match mode {
            CheckMode::Compare => format!("The calculation failed:\n{output}"),
            CheckMode::Tests => format!("The tests failed:\n{output}"),
            _ => format!("A rule isn't met:\n{output}"),
        });
    }
    match mode {
        CheckMode::Compare => {
            let printed = output
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            if printed.is_empty() {
                Verdict::Failed("The calculation printed nothing; it must print the result.".into())
            } else if same_answer(answer, printed) {
                Verdict::Passed(format!(
                    "Python worked it out again and printed {}",
                    printed.trim()
                ))
            } else {
                Verdict::Failed(format!(
                    "Your answer is \"{}\" but your own calculation printed \"{}\". At least one is wrong.",
                    answer.trim(),
                    printed.trim()
                ))
            }
        }
        CheckMode::Tests => Verdict::Passed("The tests ran and passed".into()),
        CheckMode::Constraints => Verdict::Passed("Every rule checked in Python holds".into()),
        CheckMode::None => unreachable!(),
    }
}

/// The code in an answer: a fenced block when there is one, else all of it.
pub(crate) fn code_of(answer: &str) -> String {
    if let Some(start) = answer.find("```") {
        let rest = &answer[start + 3..];
        let rest = rest.strip_prefix("python").unwrap_or(rest);
        if let Some(end) = rest.find("```") {
            return rest[..end].trim().to_string();
        }
    }
    answer.trim().to_string()
}

/// The last number in a text, if any ("$1,250.50" → 1250.5).
pub(crate) fn last_number(text: &str) -> Option<f64> {
    let cleaned: String = text.replace(',', "");
    let mut best = None;
    let chars: Vec<char> = cleaned.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let negative = chars[i] == '-'
            && i + 1 < chars.len()
            && chars[i + 1].is_ascii_digit()
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric());
        if chars[i].is_ascii_digit() || negative {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_digit()
                    || (chars[i] == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit()))
            {
                i += 1;
            }
            let number: String = chars[start..i].iter().collect();
            if let Ok(value) = number.parse::<f64>() {
                best = Some(value);
            }
        } else {
            i += 1;
        }
    }
    best
}

/// Words and digits only, lower case, for comparing short answers.
pub(crate) fn normalise(text: &str) -> String {
    let lower = text.trim().to_lowercase();
    let lower = lower
        .trim_start_matches("the answer is")
        .trim_start_matches("answer:")
        .trim();
    lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether two short answers say the same: equal numbers when both have
/// one, else the same words (or one is a word-for-word part of the other,
/// for "Ana" against "Ana owns the fish").
pub(crate) fn same_answer(a: &str, b: &str) -> bool {
    if let (Some(x), Some(y)) = (last_number(a), last_number(b)) {
        let scale = x.abs().max(y.abs()).max(1.0);
        return (x - y).abs() <= 1e-6 * scale;
    }
    let (x, y) = (normalise(a), normalise(b));
    if x.is_empty() || y.is_empty() {
        return false;
    }
    if x == y {
        return true;
    }
    let (short, long) = if x.len() <= y.len() {
        (&x, &y)
    } else {
        (&y, &x)
    };
    short.split(' ').count() <= 3 && long.split(' ').any(|w| w == short.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_words_compare() {
        assert_eq!(last_number("It costs $1,250.50 in all"), Some(1250.5));
        assert_eq!(last_number("x = -3"), Some(-3.0));
        assert_eq!(last_number("no digits"), None);
        assert!(same_answer("210 pence", "210"));
        assert!(same_answer("36", "36.0"));
        assert!(!same_answer("24", "36"));
        assert!(same_answer("Ana", "ana"));
        assert!(same_answer("Ana", "Ana owns the fish"));
        assert!(!same_answer("Ana", "Ben"));
        assert_eq!(code_of("Here:\n```python\nx = 1\n```"), "x = 1");
    }
}
