//! The listening loop: what the entity does with what it hears.
//!
//! A pure state machine. Swift feeds it what speech recognition heard (with
//! a speaker guess and whether the entity was addressed), when someone
//! starts speaking, when the entity's own speech ends, remarks it would like
//! to make (from observation or background work), and a tick about every
//! quarter second. It answers with [`Action`]s; it never calls a model.
//!
//! The social decision and the generation decision are separate: a remark
//! is a [`Remark`] the entity holds, and the loop decides *whether and when*
//! to say it (mode, a pause long enough, not too soon after its last
//! unprompted remark, still relevant). Being addressed is always answered,
//! in every mode, unless the session has ended.

use serde::{Deserialize, Serialize};

/// The person's choice of how present the entity is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Takes part: answers, and now and then says something of its own.
    HangingOut,
    /// Listens and keeps the summary; answers when addressed, otherwise
    /// silent.
    Listening,
    /// Busy with a task: answers when addressed and reports progress or a
    /// result, no other unprompted remarks.
    Working,
    /// Never starts speaking; answers when addressed.
    Quiet,
}

/// Who probably spoke. Speaker separation on a phone is a guess, and the
/// confidence travels with it so nothing downstream treats it as fact.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SpeakerGuess {
    /// A stable label for this session ("speaker 2"), or a name the person
    /// confirmed.
    pub label: String,
    /// 0 to 1.
    pub confidence: f32,
}

/// One finished stretch of speech.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Heard {
    pub speaker: SpeakerGuess,
    pub text: String,
    /// When it ended (ms).
    pub at_ms: i64,
    /// Said to the entity (its name, or a follow-up to its last words).
    pub addressed: bool,
}

/// Something the entity would like to say unprompted.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Remark {
    pub id: String,
    pub text: String,
    /// How worth saying it is, 0 to 1 (the observer's judgement).
    pub salience: f32,
    /// A progress report or result of work the person asked for.
    pub about_task: bool,
    /// After this it is stale and dropped (ms).
    pub expires_ms: i64,
}

/// The entity's turn in flight: being generated, spoken, or both.
#[derive(Clone, Debug, PartialEq)]
pub enum Turn {
    Answer,
    Remark { id: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Heard(Heard),
    /// Voice activity: someone began speaking (used for barge-in).
    SpeechStarted {
        at_ms: i64,
    },
    /// The entity's own speech ended or was cut.
    OwnSpeechEnded {
        at_ms: i64,
    },
    /// A remark to hold until a good moment.
    Offer(Remark),
    Tick {
        now_ms: i64,
    },
    SetMode(Mode),
    /// The person ended the listening session.
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Someone spoke over the entity's turn. The host must do all three, at
    /// once: stop playback, cancel the turn's generation (the model's Stop,
    /// so no compute is spent on words nobody will hear), and record in the
    /// conversation that this turn was cut off, so the next prompt knows it
    /// was interrupted and what it had said. What was left unsaid may come
    /// back as a remark only if it still matters.
    Interrupted { turn: Turn },
    /// Answer `heard` (the caller builds the prompt and streams speech).
    Answer { heard: Heard },
    /// Say a held remark now.
    Say { remark: Remark },
    /// Fold the utterances since the last summary into the live summary.
    UpdateSummary { utterances: usize },
    /// Hand the utterance to the observer (notes, memory candidates,
    /// unanswered questions). Every utterance goes here; it is cheap.
    Observe { heard: Heard },
    /// A held remark went stale.
    Drop { id: String },
    /// Stop the microphone and speech; nothing more is heard.
    Close,
}

/// The loop's tunable limits.
#[derive(Clone, Debug, PartialEq)]
pub struct Policy {
    /// Silence before the entity may take the floor unprompted.
    pub gap_ms: i64,
    /// Least time between two unprompted remarks.
    pub cooldown_ms: i64,
    /// Least salience for an unprompted remark in Hanging Out.
    pub min_salience: f32,
    /// Summarise after this many utterances, or after a pause with any.
    pub summary_every: usize,
    pub summary_pause_ms: i64,
    /// Remarks held at once; the least salient goes first.
    pub max_held: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            gap_ms: 1_500,
            cooldown_ms: 120_000,
            min_salience: 0.6,
            summary_every: 6,
            summary_pause_ms: 4_000,
            max_held: 8,
        }
    }
}

pub struct ListeningLoop {
    policy: Policy,
    mode: Mode,
    open: bool,
    /// The entity's turn in flight, from the moment it is decided (before
    /// the first token) until its speech ends.
    turn: Option<Turn>,
    /// When anyone (a person or the entity) last stopped speaking.
    quiet_since_ms: Option<i64>,
    someone_speaking: bool,
    last_unprompted_ms: Option<i64>,
    unsummarised: usize,
    held: Vec<Remark>,
}

impl ListeningLoop {
    pub fn new(mode: Mode, policy: Policy) -> Self {
        Self {
            policy,
            mode,
            open: true,
            turn: None,
            quiet_since_ms: None,
            someone_speaking: false,
            last_unprompted_ms: None,
            unsummarised: 0,
            held: Vec::new(),
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn held(&self) -> &[Remark] {
        &self.held
    }

    pub fn handle(&mut self, input: Input) -> Vec<Action> {
        if !self.open {
            return Vec::new();
        }
        let mut out = Vec::new();
        match input {
            Input::End => {
                self.open = false;
                self.held.clear();
                out.push(Action::Close);
            }
            Input::SetMode(mode) => self.mode = mode,
            Input::SpeechStarted { .. } => {
                self.someone_speaking = true;
                self.quiet_since_ms = None;
                if let Some(turn) = self.turn.take() {
                    out.push(Action::Interrupted { turn });
                }
            }
            Input::OwnSpeechEnded { at_ms } => {
                self.turn = None;
                self.quiet_since_ms = Some(at_ms);
            }
            Input::Heard(heard) => {
                self.someone_speaking = false;
                self.quiet_since_ms = Some(heard.at_ms);
                self.unsummarised += 1;
                out.push(Action::Observe {
                    heard: heard.clone(),
                });
                if self.unsummarised >= self.policy.summary_every {
                    out.push(self.summary());
                }
                if heard.addressed {
                    self.turn = Some(Turn::Answer);
                    out.push(Action::Answer { heard });
                }
            }
            Input::Offer(remark) => {
                self.held.push(remark);
                self.held.sort_by(|a, b| b.salience.total_cmp(&a.salience));
                while self.held.len() > self.policy.max_held {
                    if let Some(dropped) = self.held.pop() {
                        out.push(Action::Drop { id: dropped.id });
                    }
                }
            }
            Input::Tick { now_ms } => {
                self.held.retain(|remark| {
                    let fresh = remark.expires_ms > now_ms;
                    if !fresh {
                        out.push(Action::Drop {
                            id: remark.id.clone(),
                        });
                    }
                    fresh
                });
                let pause = self.quiet_since_ms.map(|since| now_ms - since);
                if self.unsummarised > 0 && pause.is_some_and(|p| p >= self.policy.summary_pause_ms)
                {
                    out.push(self.summary());
                }
                if let Some(remark) = self.next_remark(now_ms, pause) {
                    self.turn = Some(Turn::Remark {
                        id: remark.id.clone(),
                    });
                    self.last_unprompted_ms = Some(now_ms);
                    out.push(Action::Say { remark });
                }
            }
        }
        out
    }

    fn summary(&mut self) -> Action {
        let utterances = self.unsummarised;
        self.unsummarised = 0;
        Action::UpdateSummary { utterances }
    }

    /// The held remark to say now, if the mode, the pause and the cooldown
    /// all allow one.
    fn next_remark(&mut self, now_ms: i64, pause: Option<i64>) -> Option<Remark> {
        if self.turn.is_some()
            || self.someone_speaking
            || pause.is_none_or(|p| p < self.policy.gap_ms)
        {
            return None;
        }
        let index = self.held.iter().position(|remark| match self.mode {
            Mode::HangingOut => remark.about_task || remark.salience >= self.policy.min_salience,
            Mode::Working => remark.about_task,
            Mode::Listening | Mode::Quiet => false,
        })?;
        let remark = &self.held[index];
        // Task reports aren't held back by the cooldown; small talk is.
        let cooled = self
            .last_unprompted_ms
            .is_none_or(|last| now_ms - last >= self.policy.cooldown_ms);
        if !remark.about_task && !cooled {
            return None;
        }
        Some(self.held.remove(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(text: &str, at_ms: i64, addressed: bool) -> Input {
        Input::Heard(Heard {
            speaker: SpeakerGuess {
                label: "speaker 1".into(),
                confidence: 0.7,
            },
            text: text.into(),
            at_ms,
            addressed,
        })
    }

    fn remark(id: &str, salience: f32, about_task: bool) -> Input {
        Input::Offer(Remark {
            id: id.into(),
            text: format!("remark {id}"),
            salience,
            about_task,
            expires_ms: 1_000_000,
        })
    }

    fn says(actions: &[Action]) -> Option<String> {
        actions.iter().find_map(|action| match action {
            Action::Say { remark } => Some(remark.id.clone()),
            _ => None,
        })
    }

    #[test]
    fn being_addressed_is_answered_in_every_mode() {
        for mode in [
            Mode::HangingOut,
            Mode::Listening,
            Mode::Working,
            Mode::Quiet,
        ] {
            let mut entity = ListeningLoop::new(mode, Policy::default());
            let actions = entity.handle(heard("what do you think?", 10, true));
            assert!(
                actions.iter().any(|a| matches!(a, Action::Answer { .. })),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn it_waits_for_a_pause_before_taking_the_floor() {
        let mut entity = ListeningLoop::new(Mode::HangingOut, Policy::default());
        entity.handle(remark("a", 0.9, false));
        entity.handle(heard("so anyway", 1_000, false));
        assert_eq!(says(&entity.handle(Input::Tick { now_ms: 2_000 })), None);
        entity.handle(Input::SpeechStarted { at_ms: 2_100 });
        assert_eq!(says(&entity.handle(Input::Tick { now_ms: 4_000 })), None);
        entity.handle(heard("right", 4_500, false));
        assert_eq!(
            says(&entity.handle(Input::Tick { now_ms: 6_000 })),
            Some("a".into())
        );
    }

    #[test]
    fn low_salience_and_cooldown_keep_it_from_chattering() {
        let mut entity = ListeningLoop::new(Mode::HangingOut, Policy::default());
        entity.handle(remark("dull", 0.3, false));
        entity.handle(remark("good", 0.8, false));
        entity.handle(remark("also good", 0.7, false));
        entity.handle(heard("hm", 0, false));
        assert_eq!(
            says(&entity.handle(Input::Tick { now_ms: 2_000 })),
            Some("good".into())
        );
        entity.handle(Input::OwnSpeechEnded { at_ms: 5_000 });
        assert_eq!(says(&entity.handle(Input::Tick { now_ms: 10_000 })), None);
        assert_eq!(
            says(&entity.handle(Input::Tick { now_ms: 122_000 })),
            Some("also good".into())
        );
        entity.handle(Input::OwnSpeechEnded { at_ms: 125_000 });
        assert_eq!(says(&entity.handle(Input::Tick { now_ms: 500_000 })), None);
    }

    #[test]
    fn modes_limit_unprompted_speech() {
        for (mode, expect) in [
            (Mode::Listening, None),
            (Mode::Quiet, None),
            (Mode::Working, Some("task")),
        ] {
            let mut entity = ListeningLoop::new(mode, Policy::default());
            entity.handle(remark("chat", 0.95, false));
            entity.handle(remark("task", 0.2, true));
            entity.handle(heard("ok", 0, false));
            assert_eq!(
                says(&entity.handle(Input::Tick { now_ms: 2_000 })),
                expect.map(String::from),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn barge_in_interrupts_the_whole_turn_even_before_it_speaks() {
        let mut entity = ListeningLoop::new(Mode::HangingOut, Policy::default());
        // Answer decided; the model is still on its first tokens.
        entity.handle(heard("hey, what's that?", 0, true));
        assert_eq!(
            entity.handle(Input::SpeechStarted { at_ms: 300 }),
            vec![Action::Interrupted { turn: Turn::Answer }]
        );
        assert_eq!(entity.handle(Input::SpeechStarted { at_ms: 400 }), vec![]);
        // A remark is interrupted the same way, and names itself.
        entity.handle(remark("r", 0.9, false));
        entity.handle(heard("anyway", 1_000, false));
        assert_eq!(
            says(&entity.handle(Input::Tick { now_ms: 3_000 })),
            Some("r".into())
        );
        assert_eq!(
            entity.handle(Input::SpeechStarted { at_ms: 3_200 }),
            vec![Action::Interrupted {
                turn: Turn::Remark { id: "r".into() }
            }]
        );
    }

    #[test]
    fn after_its_turn_ends_speech_is_not_an_interruption() {
        let mut entity = ListeningLoop::new(Mode::HangingOut, Policy::default());
        entity.handle(heard("hi there", 0, true));
        entity.handle(Input::OwnSpeechEnded { at_ms: 2_000 });
        assert_eq!(entity.handle(Input::SpeechStarted { at_ms: 2_500 }), vec![]);
    }

    #[test]
    fn with_nothing_worth_saying_it_stays_silent() {
        let mut entity = ListeningLoop::new(Mode::HangingOut, Policy::default());
        entity.handle(remark("meh", 0.4, false));
        for i in 0..20 {
            entity.handle(heard("chatter", i * 3_000, false));
            assert_eq!(
                says(&entity.handle(Input::Tick {
                    now_ms: i * 3_000 + 2_000
                })),
                None
            );
        }
    }

    #[test]
    fn stale_remarks_are_dropped_and_held_remarks_are_bounded() {
        let policy = Policy {
            max_held: 2,
            ..Policy::default()
        };
        let mut entity = ListeningLoop::new(Mode::Quiet, policy);
        entity.handle(remark("a", 0.5, false));
        entity.handle(remark("b", 0.9, false));
        let actions = entity.handle(remark("c", 0.7, false));
        assert_eq!(actions, vec![Action::Drop { id: "a".into() }]);
        let actions = entity.handle(Input::Tick { now_ms: 2_000_000 });
        assert_eq!(
            actions
                .iter()
                .filter(|a| matches!(a, Action::Drop { .. }))
                .count(),
            2
        );
        assert!(entity.held().is_empty());
    }

    #[test]
    fn summaries_follow_volume_or_a_pause() {
        let mut entity = ListeningLoop::new(Mode::Listening, Policy::default());
        let mut summaries = 0;
        for i in 0..6 {
            summaries += entity
                .handle(heard("blah", i * 100, false))
                .iter()
                .filter(|a| matches!(a, Action::UpdateSummary { .. }))
                .count();
        }
        assert_eq!(summaries, 1);
        entity.handle(heard("one more", 1_000, false));
        assert!(entity
            .handle(Input::Tick { now_ms: 5_000 })
            .contains(&Action::UpdateSummary { utterances: 1 }));
    }

    #[test]
    fn ending_the_session_closes_everything() {
        let mut entity = ListeningLoop::new(Mode::HangingOut, Policy::default());
        entity.handle(remark("a", 0.9, false));
        assert_eq!(entity.handle(Input::End), vec![Action::Close]);
        assert_eq!(entity.handle(heard("hello?", 10, true)), vec![]);
        assert_eq!(entity.handle(Input::Tick { now_ms: 100_000 }), vec![]);
    }
}
