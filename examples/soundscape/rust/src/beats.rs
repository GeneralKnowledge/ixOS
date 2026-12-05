//! Beats: binaural beats, two pure tones a few hertz apart, one in each
//! ear (`docs/stretch.md`, "Beats"). The left ear hears the base tone, the
//! right ear the base plus the beat, and the two are heard together as one
//! tone that pulses at the beat. They need headphones.
//!
//! Offered as sounds to enjoy, alone or under a stretch or a song; the app
//! makes no claim about what they do.
//!
//! Every change glides (pitch over about a second, level over half a
//! second) and the phases run on, so nothing clicks.

use std::f64::consts::TAU;
use std::sync::Mutex;

/// The lowest and highest base tone, in hertz.
pub const MIN_BASE_HZ: f64 = 40.0;
pub const MAX_BASE_HZ: f64 = 1_000.0;
/// The slowest and fastest beat, in hertz.
pub const MIN_BEAT_HZ: f64 = 0.5;
pub const MAX_BEAT_HZ: f64 = 45.0;
/// How long a pitch change glides, in seconds.
const PITCH_GLIDE: f64 = 1.0;
/// How long a level change (and starting and stopping) glides.
const LEVEL_GLIDE: f64 = 0.5;

/// What the beats sound like.
#[derive(uniffi::Record, Clone, Copy, Debug, PartialEq)]
pub struct BeatSettings {
    /// The left ear's tone, in hertz.
    pub base_hz: f64,
    /// How far above it the right ear's tone is: the speed of the pulse.
    pub beat_hz: f64,
    /// How loud, 0 to 1 (1 is a sine at full scale; the app keeps it low).
    pub level: f64,
}

impl Default for BeatSettings {
    fn default() -> Self {
        Self {
            base_hz: 200.0,
            beat_hz: 10.0,
            level: 0.25,
        }
    }
}

impl BeatSettings {
    pub fn clamped(self) -> Self {
        let pick = |v: f64, lo: f64, hi: f64, or: f64| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                or
            }
        };
        Self {
            base_hz: pick(self.base_hz, MIN_BASE_HZ, MAX_BASE_HZ, 200.0),
            beat_hz: pick(self.beat_hz, MIN_BEAT_HZ, MAX_BEAT_HZ, 10.0),
            level: pick(self.level, 0.0, 1.0, 0.25),
        }
    }
}

/// The settings Beats opens with.
#[uniffi::export]
pub fn default_beat_settings() -> BeatSettings {
    BeatSettings::default()
}

/// A choice the app offers: its name and value in hertz.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct BeatChoice {
    pub label: String,
    pub hz: f64,
}

/// The base tones offered, lowest first.
#[uniffi::export]
pub fn beat_base_tones() -> Vec<BeatChoice> {
    [100.0, 136.1, 200.0, 432.0, 528.0, 741.0]
        .into_iter()
        .map(|hz| BeatChoice {
            label: format!("{} Hz", trim(hz)),
            hz,
        })
        .collect()
}

/// The beats offered, slowest first, by the names the bands are known by.
#[uniffi::export]
pub fn beat_speeds() -> Vec<BeatChoice> {
    [
        ("Delta", 2.0),
        ("Theta", 6.0),
        ("Alpha", 10.0),
        ("Beta", 18.0),
        ("Gamma", 40.0),
    ]
    .into_iter()
    .map(|(name, hz)| BeatChoice {
        label: format!("{name} · {} Hz", trim(hz)),
        hz,
    })
    .collect()
}

fn trim(hz: f64) -> String {
    if hz.fract() == 0.0 {
        format!("{}", hz as u64)
    } else {
        format!("{hz:.1}")
    }
}

/// Makes the two tones, a block at a time, for the audio engine.
#[derive(uniffi::Object)]
pub struct BeatGenerator {
    inner: Mutex<Tones>,
}

#[uniffi::export]
impl BeatGenerator {
    /// Silent until `start`; starting fades in.
    #[uniffi::constructor]
    pub fn new(sample_rate: u32, settings: BeatSettings) -> Self {
        Self {
            inner: Mutex::new(Tones::new(sample_rate, settings)),
        }
    }

    /// The next `frames` frames, stereo interleaved (left, right, ...).
    pub fn next_block(&self, frames: u32) -> Vec<f32> {
        self.lock().block(frames.min(1 << 16) as usize)
    }

    /// Glides to new settings.
    pub fn set_settings(&self, settings: BeatSettings) {
        self.lock().target = settings.clamped();
    }

    pub fn settings(&self) -> BeatSettings {
        self.lock().target
    }

    /// Fades in (`true`) or out (`false`).
    pub fn set_on(&self, on: bool) {
        self.lock().on = on;
    }

    /// Whether a fade out has reached silence.
    pub fn is_silent(&self) -> bool {
        let tones = self.lock();
        !tones.on && tones.level == 0.0
    }
}

impl BeatGenerator {
    fn lock(&self) -> std::sync::MutexGuard<'_, Tones> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Tones {
    rate: f64,
    target: BeatSettings,
    on: bool,
    left_hz: f64,
    right_hz: f64,
    level: f64,
    left_phase: f64,
    right_phase: f64,
}

impl Tones {
    fn new(sample_rate: u32, settings: BeatSettings) -> Self {
        let settings = settings.clamped();
        Self {
            rate: sample_rate.max(1) as f64,
            target: settings,
            on: true,
            left_hz: settings.base_hz,
            right_hz: settings.base_hz + settings.beat_hz,
            level: 0.0,
            left_phase: 0.0,
            right_phase: 0.0,
        }
    }

    fn block(&mut self, frames: usize) -> Vec<f32> {
        let left_goal = self.target.base_hz;
        let right_goal = self.target.base_hz + self.target.beat_hz;
        let level_goal = if self.on { self.target.level } else { 0.0 };
        // Each sample moves a fixed share of the way, so a glide takes
        // about the same time whatever the size of the change.
        let pitch_step = 1.0 - (-1.0 / (PITCH_GLIDE / 5.0 * self.rate)).exp();
        let level_step = 1.0 / (LEVEL_GLIDE * self.rate);
        let mut out = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            self.left_hz += (left_goal - self.left_hz) * pitch_step;
            self.right_hz += (right_goal - self.right_hz) * pitch_step;
            if (self.level - level_goal).abs() <= level_step {
                self.level = level_goal;
            } else if self.level < level_goal {
                self.level += level_step;
            } else {
                self.level -= level_step;
            }
            out.push((self.level * self.left_phase.sin()) as f32);
            out.push((self.level * self.right_phase.sin()) as f32);
            self.left_phase = (self.left_phase + TAU * self.left_hz / self.rate) % TAU;
            self.right_phase = (self.right_phase + TAU * self.right_hz / self.rate) % TAU;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where a channel's zero crossings fall, to measure its pitch.
    fn pitch(samples: &[f32], rate: f64) -> f64 {
        let ups = samples
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count();
        ups as f64 * rate / samples.len() as f64
    }

    fn channel(block: &[f32], c: usize) -> Vec<f32> {
        block.iter().skip(c).step_by(2).copied().collect()
    }

    #[test]
    fn left_is_the_base_and_right_is_the_beat_above() {
        let tones = BeatGenerator::new(48_000, BeatSettings::default());
        let block = tones.next_block(48_000);
        assert!((pitch(&channel(&block, 0), 48_000.0) - 200.0).abs() <= 1.0);
        assert!((pitch(&channel(&block, 1), 48_000.0) - 210.0).abs() <= 1.0);
    }

    #[test]
    fn fades_in_and_out_without_jumps() {
        let tones = BeatGenerator::new(48_000, BeatSettings::default());
        let mut all = tones.next_block(48_000);
        tones.set_settings(BeatSettings {
            base_hz: 432.0,
            beat_hz: 4.0,
            level: 0.1,
        });
        all.extend(tones.next_block(48_000));
        tones.set_on(false);
        all.extend(tones.next_block(48_000));
        assert!(tones.is_silent());
        assert_eq!(all[0], 0.0);
        // No sample-to-sample step larger than the steepest a 1 kHz sine
        // at this level could take.
        for c in 0..2 {
            let ch = channel(&all, c);
            let worst = ch
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 0.25 * TAU as f32 * 1000.0 / 48_000.0, "{worst}");
        }
        // After the glide the new pitch holds.
        let settled = tones.settings();
        assert_eq!(settled.base_hz, 432.0);
    }

    #[test]
    fn settings_stay_in_range() {
        let wild = BeatSettings {
            base_hz: 1e9,
            beat_hz: f64::NAN,
            level: -3.0,
        }
        .clamped();
        assert_eq!(
            (wild.base_hz, wild.beat_hz, wild.level),
            (1000.0, 10.0, 0.0)
        );
    }

    #[test]
    fn choices_read_naturally() {
        assert!(beat_base_tones().iter().any(|c| c.label == "432 Hz"));
        assert!(beat_base_tones().iter().any(|c| c.label == "136.1 Hz"));
        assert_eq!(beat_speeds()[2].label, "Alpha · 10 Hz");
    }
}
