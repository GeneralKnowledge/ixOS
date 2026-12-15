//! The switches: every technique Think It Through uses can be turned off on
//! its own, so a run with it and a run without it can be compared on the
//! phone. The 1060 lab's capability study measures the same techniques on
//! the laptop; until it reports, no default is a finding.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// How much work a question gets.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReasonerEffort {
    /// Chosen from the question, then raised if a check fails.
    Auto,
    /// One answer, no plan, no check.
    Quick,
    /// A plan, one answer, a check, and a fix if the check fails.
    Careful,
    /// A plan, up to three different approaches, checks, fixes and (when
    /// switched on) a second opinion.
    Thorough,
}

/// The switches, kept between launches.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReasonerSettings {
    pub effort: ReasonerEffort,
    /// A short task contract (outcome, what it may rely on, what a correct
    /// answer looks like, what to do when it can't establish one) instead
    /// of a general instruction.
    pub task_contract: bool,
    /// A short plan of steps before answering (Careful and Thorough).
    pub plan_first: bool,
    /// Qwen's thinking mode before each answer, up to `thinking_tokens`.
    pub thinking: bool,
    pub thinking_tokens: u32,
    /// A small state record (objective, known, established, unresolved,
    /// next) that the harness keeps and gives to each new attempt instead
    /// of the whole history.
    pub working_memory: bool,
    /// Lets the model use the phone's tools (a calculator, the clock,
    /// where the phone is, sunrise and sunset) instead of guessing.
    pub use_tools: bool,
    /// Runs the model's own calculation or tests in Python and compares
    /// the result with its answer.
    pub python_checks: bool,
    /// Another pass looks for one likely mistake (Thorough, and Auto when
    /// it raises the effort to Thorough).
    pub second_opinion: bool,
    /// The phone says each step aloud (the screen always shows them).
    pub narrate: bool,
}

impl Default for ReasonerSettings {
    fn default() -> Self {
        Self {
            effort: ReasonerEffort::Auto,
            task_contract: true,
            plan_first: true,
            thinking: false,
            thinking_tokens: 384,
            working_memory: true,
            use_tools: true,
            python_checks: true,
            second_opinion: true,
            narrate: true,
        }
    }
}

/// Fewest and most thinking tokens a run may ask for.
pub const THINKING_MIN: u32 = 64;
pub const THINKING_MAX: u32 = 2048;

impl ReasonerSettings {
    pub(crate) fn clamped(mut self) -> Self {
        self.thinking_tokens = self.thinking_tokens.clamp(THINKING_MIN, THINKING_MAX);
        self
    }

    pub(crate) fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
            .clamped()
    }

    pub(crate) fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let text = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let partial = path.with_extension("partial");
        fs::write(&partial, text)?;
        fs::rename(partial, path)
    }

    /// A short label for a run's record ("Auto, plan, checks").
    pub(crate) fn label(&self) -> String {
        let mut parts = vec![match self.effort {
            ReasonerEffort::Auto => "Auto",
            ReasonerEffort::Quick => "Quick",
            ReasonerEffort::Careful => "Careful",
            ReasonerEffort::Thorough => "Thorough",
        }
        .to_string()];
        for (on, name) in [
            (self.task_contract, "contract"),
            (self.plan_first, "plan"),
            (self.thinking, "thinking"),
            (self.working_memory, "memory"),
            (self.use_tools, "tools"),
            (self.python_checks, "checks"),
            (self.second_opinion, "second opinion"),
        ] {
            if on {
                parts.push(name.to_string());
            }
        }
        parts.join(", ")
    }
}
