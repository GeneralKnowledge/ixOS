//! The rules behind the Experience's GPU worlds (`docs/visual-engine.md`):
//! what the sound says to the picture, and how hard the phone may work to
//! draw it.
//!
//! Swift draws with Metal and reports how long each frame took on the GPU;
//! [`VisualGovernor`] answers how many frames a second to draw and at what
//! share of the screen's resolution, from the phone's temperature, Low
//! Power Mode, Reduce Motion, whether anything is playing and the measured
//! cost. It lowers resolution first and frame rate last, and climbs back
//! slowly, so the picture doesn't pump.

use std::sync::Mutex;

/// How warm the phone says it is (`ProcessInfo.thermalState`).
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
}

/// What the governor knows about the phone and the person.
#[derive(uniffi::Record, Clone, Copy, Debug, PartialEq)]
pub struct VisualConditions {
    /// The screen's fastest refresh (`UIScreen.maximumFramesPerSecond`).
    pub max_fps: u32,
    pub thermal: Thermal,
    pub low_power: bool,
    pub reduce_motion: bool,
    /// Whether anything is playing (a stretch, Beats or a song).
    pub sound_playing: bool,
}

/// How to draw: frames a second and the share of the screen's pixels on
/// each side (1 is full resolution).
#[derive(uniffi::Record, Clone, Copy, Debug, PartialEq)]
pub struct VisualPlan {
    pub fps: u32,
    pub scale: f64,
}

/// The lowest resolution share the governor goes to.
pub const MIN_SCALE: f64 = 0.5;
const SCALE_STEP: f64 = 0.1;
/// Frames between two changes, so one slow frame changes nothing.
const SETTLE_FRAMES: u32 = 45;
/// Above this share of a frame's time on the GPU, draw less.
const BUSY: f64 = 0.75;
/// Below it, there is room to draw more.
const IDLE: f64 = 0.35;
const RATES: [u32; 4] = [20, 30, 60, 120];

impl VisualConditions {
    /// The most the conditions allow: frames a second and resolution.
    /// 60 is the ceiling for now; 120 waits for battery measurements on
    /// the phone.
    fn ceiling(&self) -> VisualPlan {
        let screen = self.max_fps.clamp(20, 60);
        let (fps, scale) = match self.thermal {
            Thermal::Critical => (20, MIN_SCALE),
            Thermal::Serious => (30, 0.7),
            Thermal::Fair => (screen, 0.85),
            Thermal::Nominal => (screen, 1.0),
        };
        let fps = if self.low_power || self.reduce_motion || !self.sound_playing {
            fps.min(30)
        } else {
            fps
        };
        VisualPlan { fps, scale }
    }
}

/// Decides how to draw, frame by frame.
#[derive(uniffi::Object)]
pub struct VisualGovernor {
    inner: Mutex<Governor>,
}

#[uniffi::export]
impl VisualGovernor {
    #[uniffi::constructor]
    pub fn new(conditions: VisualConditions) -> Self {
        let ceiling = conditions.ceiling();
        Self {
            inner: Mutex::new(Governor {
                conditions,
                plan: ceiling,
                average: None,
                since_change: 0,
            }),
        }
    }

    /// New conditions take effect at once where they lower the ceiling;
    /// where they raise it, the plan climbs as the frames allow.
    pub fn set_conditions(&self, conditions: VisualConditions) -> VisualPlan {
        let mut g = self.lock();
        g.conditions = conditions;
        let ceiling = conditions.ceiling();
        let before = g.plan;
        g.plan.fps = g.plan.fps.min(ceiling.fps);
        g.plan.scale = g.plan.scale.min(ceiling.scale);
        if g.plan.fps == 0 {
            g.plan.fps = ceiling.fps;
        }
        if g.plan != before {
            // A new plan settles before the frames may change it again.
            g.since_change = 0;
        }
        g.plan
    }

    /// A frame finished, taking `gpu_seconds` on the GPU. Returns the plan
    /// for the frames after it.
    pub fn frame(&self, gpu_seconds: f64) -> VisualPlan {
        self.lock().frame(gpu_seconds)
    }

    pub fn plan(&self) -> VisualPlan {
        self.lock().plan
    }
}

impl VisualGovernor {
    fn lock(&self) -> std::sync::MutexGuard<'_, Governor> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Governor {
    conditions: VisualConditions,
    plan: VisualPlan,
    /// The GPU time per frame, eased over the last frames.
    average: Option<f64>,
    since_change: u32,
}

impl Governor {
    fn frame(&mut self, gpu_seconds: f64) -> VisualPlan {
        if !gpu_seconds.is_finite() || gpu_seconds < 0.0 {
            return self.plan;
        }
        let average = match self.average {
            Some(a) => a + (gpu_seconds - a) * 0.1,
            None => gpu_seconds,
        };
        self.average = Some(average);
        self.since_change += 1;
        if self.since_change < SETTLE_FRAMES {
            return self.plan;
        }
        let ceiling = self.conditions.ceiling();
        let load = average * self.plan.fps as f64;
        let before = self.plan;
        if load > BUSY {
            if self.plan.scale > MIN_SCALE + 1e-9 {
                self.plan.scale = (self.plan.scale - SCALE_STEP).max(MIN_SCALE);
            } else if let Some(slower) = RATES.iter().rev().find(|&&r| r < self.plan.fps) {
                self.plan.fps = *slower;
            }
        } else if load < IDLE {
            // Frame rate back first (it matters most for smoothness), then
            // resolution.
            let faster = RATES
                .iter()
                .find(|&&r| r > self.plan.fps && r <= ceiling.fps);
            // Only climb if the faster rate would still be idle enough.
            match faster {
                Some(&r) if average * r as f64 <= BUSY * 0.8 => self.plan.fps = r,
                _ if self.plan.scale < ceiling.scale - 1e-9 => {
                    self.plan.scale = (self.plan.scale + SCALE_STEP).min(ceiling.scale);
                }
                _ => {}
            }
        }
        self.plan.scale = round_scale(self.plan.scale);
        if self.plan != before {
            self.since_change = 0;
        }
        self.plan
    }
}

fn round_scale(scale: f64) -> f64 {
    (scale * 100.0).round() / 100.0
}

/// What the sound says to the picture, each 0 to 1.
#[derive(uniffi::Record, Clone, Copy, Debug, PartialEq, Default)]
pub struct VisualSignals {
    /// The lowest third of the bands.
    pub bass: f64,
    pub mid: f64,
    /// The highest third.
    pub treble: f64,
    /// All bands together.
    pub energy: f64,
}

/// Turns the band levels of the block playing (RMS, lowest band first) into
/// the signals the worlds read. Levels sit around 0.01 to 0.2, so each is
/// lifted (square root) to move visibly with a quiet song. No bands give
/// silence.
#[uniffi::export]
pub fn visual_signals(band_levels: Vec<f32>) -> VisualSignals {
    let lifted: Vec<f64> = band_levels
        .iter()
        .map(|&l| {
            let l = if l.is_finite() {
                l.max(0.0) as f64
            } else {
                0.0
            };
            (l.sqrt() * 2.2).min(1.0)
        })
        .collect();
    if lifted.is_empty() {
        return VisualSignals::default();
    }
    let mean = |part: &[f64]| {
        if part.is_empty() {
            0.0
        } else {
            part.iter().sum::<f64>() / part.len() as f64
        }
    };
    let n = lifted.len();
    let third = n.div_ceil(3);
    let bass = mean(&lifted[..third.min(n)]);
    let treble = mean(&lifted[n.saturating_sub(third)..]);
    let middle = &lifted[third.min(n)..n.saturating_sub(third).max(third.min(n))];
    let mid = if middle.is_empty() {
        (bass + treble) / 2.0
    } else {
        mean(middle)
    };
    VisualSignals {
        bass,
        mid,
        treble,
        energy: mean(&lifted),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cool() -> VisualConditions {
        VisualConditions {
            max_fps: 120,
            thermal: Thermal::Nominal,
            low_power: false,
            reduce_motion: false,
            sound_playing: true,
        }
    }

    fn run(g: &VisualGovernor, gpu: f64, frames: usize) -> VisualPlan {
        let mut plan = g.plan();
        for _ in 0..frames {
            plan = g.frame(gpu);
        }
        plan
    }

    #[test]
    fn starts_at_the_ceiling() {
        let g = VisualGovernor::new(cool());
        assert_eq!(
            g.plan(),
            VisualPlan {
                fps: 60,
                scale: 1.0
            }
        );
        let mut slow = cool();
        slow.max_fps = 60;
        slow.low_power = true;
        assert_eq!(VisualGovernor::new(slow).plan().fps, 30);
        slow.low_power = false;
        slow.sound_playing = false;
        assert_eq!(VisualGovernor::new(slow).plan().fps, 30);
    }

    #[test]
    fn heavy_frames_lower_resolution_before_frame_rate() {
        let g = VisualGovernor::new(cool());
        // 15 ms a frame at 60 fps is 90% of the time.
        let plan = run(&g, 0.015, 45 * 3);
        assert_eq!(plan.fps, 60);
        assert!(plan.scale < 1.0 && plan.scale >= MIN_SCALE);
        let plan = run(&g, 0.015, 45 * 20);
        assert_eq!(plan.scale, MIN_SCALE);
        assert_eq!(plan.fps, 30);
    }

    #[test]
    fn light_frames_climb_back_slowly() {
        let g = VisualGovernor::new(cool());
        run(&g, 0.015, 45 * 20);
        // One light frame changes nothing.
        assert_eq!(g.frame(0.001).fps, 30);
        let plan = run(&g, 0.002, 45 * 20);
        assert_eq!(
            plan,
            VisualPlan {
                fps: 60,
                scale: 1.0
            }
        );
    }

    #[test]
    fn heat_lowers_the_plan_at_once() {
        let g = VisualGovernor::new(cool());
        let mut hot = cool();
        hot.thermal = Thermal::Serious;
        assert_eq!(
            g.set_conditions(hot),
            VisualPlan {
                fps: 30,
                scale: 0.7
            }
        );
        // And it stays there, however light the frames.
        assert_eq!(
            run(&g, 0.001, 45 * 10),
            VisualPlan {
                fps: 30,
                scale: 0.7
            }
        );
        hot.thermal = Thermal::Critical;
        assert_eq!(g.set_conditions(hot).scale, MIN_SCALE);
        hot.thermal = Thermal::Nominal;
        g.set_conditions(hot);
        assert_eq!(
            run(&g, 0.001, 45 * 20),
            VisualPlan {
                fps: 60,
                scale: 1.0
            }
        );
    }

    #[test]
    fn a_lowered_plan_settles_before_climbing() {
        let g = VisualGovernor::new(cool());
        // Long enough that the frames may change the plan at once.
        run(&g, 0.001, 45);
        let mut hot = cool();
        hot.thermal = Thermal::Fair;
        assert_eq!(g.set_conditions(hot).scale, 0.85);
        hot.thermal = Thermal::Nominal;
        g.set_conditions(hot);
        // The first light frame after the change changes nothing.
        assert_eq!(g.frame(0.001).scale, 0.85);
        // Stopping the sound keeps a lower adapted rate.
        run(&g, 0.015, 45 * 20);
        let mut quiet = cool();
        quiet.sound_playing = false;
        assert_eq!(g.set_conditions(quiet).fps, 30);
        let low = VisualGovernor::new(cool());
        run(&low, 0.04, 45 * 30);
        assert_eq!(low.plan().fps, 20);
        assert_eq!(low.set_conditions(quiet).fps, 20);
    }

    #[test]
    fn nonsense_timings_are_ignored() {
        let g = VisualGovernor::new(cool());
        for t in [f64::NAN, -1.0, f64::INFINITY] {
            assert_eq!(
                g.frame(t),
                VisualPlan {
                    fps: 60,
                    scale: 1.0
                }
            );
        }
    }

    #[test]
    fn signals_split_the_bands() {
        let s = visual_signals(vec![0.2, 0.2, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert!(s.bass > 0.9 && s.mid == 0.0 && s.treble == 0.0, "{s:?}");
        assert!((s.energy - s.bass / 3.0).abs() < 1e-9);
        let one = visual_signals(vec![0.05]);
        assert_eq!(one.bass, one.treble);
        assert_eq!(visual_signals(vec![]), VisualSignals::default());
        let wild = visual_signals(vec![f32::NAN, 9.0, -1.0]);
        assert!(wild.energy <= 1.0 && wild.energy >= 0.0);
    }
}
