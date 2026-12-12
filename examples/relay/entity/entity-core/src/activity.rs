//! Where a piece of the entity's work may run, given what iOS allows now.
//!
//! The activity classes are the Entity Activity Scheduling track's (direct
//! interaction down to self-directed research), so the phone and the laptop
//! name the same things. The activity manager decides *what* the entity
//! wants to do; this decides *where and when it can honestly happen*:
//!
//! - In the foreground everything may run on the phone.
//! - Behind the lock screen, a listening session the person started keeps
//!   going (the audio background mode, with the system's microphone
//!   indicator showing): it hears, notes, answers and takes part as its mode
//!   allows. iOS revokes the GPU from background apps, so on-phone models
//!   switch to the CPU or the laptop (`models.rs`); heavy work goes to the
//!   laptop or waits.
//! - Long work the person started may continue with
//!   `BGContinuedProcessingTask` (iOS 26): it must be started from the
//!   foreground, shows its progress in a Live Activity the person can
//!   cancel, and must keep reporting progress or iOS ends it first.
//! - Otherwise background time is iOS's to give (`BGAppRefreshTask`,
//!   `BGProcessingTask`, often only while charging), so the work waits for
//!   it, or goes to the laptop, which keeps the entity's longer-running
//!   state and tells the phone (a notification) when something is worth it.

use serde::{Deserialize, Serialize};

/// What the work is (the Entity Activity Scheduling classes, highest first).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ActivityClass {
    /// Someone spoke to it.
    DirectInteraction,
    /// Joining a conversation it is part of.
    Participation,
    /// Following the conversation: transcripts, notes, the live summary.
    Understanding,
    /// Consolidating memory (the Memory Steward's work).
    MemoryMaintenance,
    /// Looking something up, running a tool chain, building a workspace.
    Research,
}

/// What the app is allowed to do at this moment.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AppState {
    /// On screen.
    Foreground,
    /// Off screen, with a listening session the person started still
    /// recording (audio background mode).
    ListeningInBackground,
    /// Off screen and about to be suspended: a few seconds at most.
    Background,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Conditions {
    pub app: AppState,
    /// The laptop's model server answered recently over the tailnet.
    pub laptop_reachable: bool,
    pub charging: bool,
    pub low_power_mode: bool,
    pub thermal: Thermal,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Work {
    pub class: ActivityClass,
    /// Rough phone time it needs (model tokens, tool calls).
    pub phone_seconds: u32,
    /// The person asked for it (only such work may use a continued
    /// processing task).
    pub person_started: bool,
}

/// Where and when the work runs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "placement", rename_all = "snake_case")]
pub enum Placement {
    /// On the phone, now.
    PhoneNow,
    /// On the phone, as a `BGContinuedProcessingTask` submitted now from the
    /// foreground, with a progress Live Activity.
    ContinuedTask,
    /// On the laptop; the phone is told when it is done.
    Laptop,
    /// When iOS next grants background time (or the app is opened).
    Later { reason: String },
    /// Not at all in this state; say why rather than pretend.
    NotNow { reason: String },
}

/// Work above this is "long": continued tasks are for minutes, not seconds.
pub const LONG_WORK_SECONDS: u32 = 30;

pub fn place(work: &Work, now: &Conditions) -> Placement {
    let strained =
        now.low_power_mode || matches!(now.thermal, Thermal::Serious | Thermal::Critical);
    let heavy_elsewhere = || {
        if now.laptop_reachable {
            Placement::Laptop
        } else {
            Placement::Later {
                reason: "waiting for background time or the laptop".into(),
            }
        }
    };
    match (work.class, now.app) {
        // Conversation happens where the people are, or not at all.
        (ActivityClass::DirectInteraction | ActivityClass::Understanding, AppState::Foreground)
        | (
            ActivityClass::DirectInteraction | ActivityClass::Understanding,
            AppState::ListeningInBackground,
        ) => Placement::PhoneNow,
        // A listening session the person started is genuine audio work, so
        // the entity keeps taking part behind the lock screen. Its phone
        // model must not use the GPU there (see `models.rs`).
        (ActivityClass::Participation, AppState::Foreground | AppState::ListeningInBackground) => {
            Placement::PhoneNow
        }
        (
            ActivityClass::DirectInteraction
            | ActivityClass::Understanding
            | ActivityClass::Participation,
            AppState::Background,
        ) => Placement::NotNow {
            reason: "iOS suspends the app; listening stopped".into(),
        },
        (ActivityClass::MemoryMaintenance | ActivityClass::Research, app) => {
            let long = work.phone_seconds > LONG_WORK_SECONDS;
            if strained {
                return heavy_elsewhere();
            }
            match app {
                AppState::Foreground if !long => Placement::PhoneNow,
                AppState::Foreground if work.person_started => {
                    if now.laptop_reachable {
                        Placement::Laptop
                    } else {
                        Placement::ContinuedTask
                    }
                }
                _ => heavy_elsewhere(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conditions(app: AppState) -> Conditions {
        Conditions {
            app,
            laptop_reachable: false,
            charging: false,
            low_power_mode: false,
            thermal: Thermal::Nominal,
        }
    }

    fn work(class: ActivityClass, phone_seconds: u32, person_started: bool) -> Work {
        Work {
            class,
            phone_seconds,
            person_started,
        }
    }

    #[test]
    fn conversation_needs_the_foreground_or_a_listening_session() {
        let answer = work(ActivityClass::DirectInteraction, 5, false);
        assert_eq!(
            place(&answer, &conditions(AppState::Foreground)),
            Placement::PhoneNow
        );
        assert_eq!(
            place(&answer, &conditions(AppState::ListeningInBackground)),
            Placement::PhoneNow
        );
        assert!(matches!(
            place(&answer, &conditions(AppState::Background)),
            Placement::NotNow { .. }
        ));
        let join = work(ActivityClass::Participation, 5, false);
        assert_eq!(
            place(&join, &conditions(AppState::ListeningInBackground)),
            Placement::PhoneNow
        );
        assert!(matches!(
            place(&join, &conditions(AppState::Background)),
            Placement::NotNow { .. }
        ));
        let research = work(ActivityClass::Research, 10, false);
        assert!(matches!(
            place(&research, &conditions(AppState::ListeningInBackground)),
            Placement::Later { .. }
        ));
    }

    #[test]
    fn long_work_the_person_started_uses_a_continued_task_or_the_laptop() {
        let research = work(ActivityClass::Research, 300, true);
        assert_eq!(
            place(&research, &conditions(AppState::Foreground)),
            Placement::ContinuedTask
        );
        let mut laptop = conditions(AppState::Foreground);
        laptop.laptop_reachable = true;
        assert_eq!(place(&research, &laptop), Placement::Laptop);
    }

    #[test]
    fn self_started_long_work_never_claims_a_continued_task() {
        let curiosity = work(ActivityClass::Research, 300, false);
        assert!(matches!(
            place(&curiosity, &conditions(AppState::Foreground)),
            Placement::Later { .. }
        ));
        let short = work(ActivityClass::Research, 10, false);
        assert_eq!(
            place(&short, &conditions(AppState::Foreground)),
            Placement::PhoneNow
        );
        assert!(matches!(
            place(&short, &conditions(AppState::Background)),
            Placement::Later { .. }
        ));
    }

    #[test]
    fn a_hot_or_low_power_phone_hands_work_off() {
        let mut hot = conditions(AppState::Foreground);
        hot.thermal = Thermal::Serious;
        let consolidate = work(ActivityClass::MemoryMaintenance, 5, false);
        assert!(matches!(place(&consolidate, &hot), Placement::Later { .. }));
        hot.laptop_reachable = true;
        assert_eq!(place(&consolidate, &hot), Placement::Laptop);
    }
}
