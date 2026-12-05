//! What the Experience's worlds draw from, frame by frame
//! (`docs/visual-engine.md`). The signal layer (`signal.rs`) says what the
//! sound is doing; [`SceneDirector`] turns that into what a picture needs:
//! levels eased so they glide, a distance travelled that grows faster when
//! the music is louder, shockwaves sent out by strong hits, a glow on a
//! hit, and a palette that moves on when the music changes section.
//!
//! The same frame feeds every world (Bloom, Flow, Tunnel and the Canvas
//! fallback), so a scene only decides how things look; the director
//! decides what moves and when. With nothing heard the levels drift on
//! their own.
//!
//! Gentle on the eyes: the glow comes back at most three times a second
//! (WCAG 2.3.1), shockwaves are rings that move, not flashes of the whole
//! screen, and with Dim Flashing Lights the glow, the shockwaves and the
//! speed of every change are kept small.

use std::sync::Mutex;

use crate::presets::{scene_presets, ScenePalette, ScenePreset, SceneShape, SceneWorld};
use crate::signal::{SoundFeatures, BAND_COUNT};

/// How many shockwaves a scene draws at once.
pub const SHOCK_COUNT: usize = 4;
/// How long a shockwave lasts, in seconds.
pub const SHOCK_LIFE: f64 = 3.0;
/// The shortest gap between two shockwaves, in seconds.
const SHOCK_GAP: f64 = 0.25;
/// A hit needs at least this accent (its strength against recent hits)
/// to send a shockwave; quieter ticks only glow.
const SHOCK_ACCENT: f64 = 0.35;
/// The glow fades over this many seconds and comes back at most this
/// often, which keeps it under three flashes a second.
const GLOW_FADE: f64 = 0.25;
const GLOW_GAP: f64 = 0.34;
/// With Dim Flashing Lights, the most the glow and a shockwave may be.
const CALM_GLOW: f64 = 0.15;
const CALM_SHOCK: f64 = 0.25;
/// How far a level may move in a second, and how quickly it follows.
const LEVEL_RATE: f64 = 2.5;
const LEVEL_RATE_CALM: f64 = 0.4;
const FOLLOW: f64 = 10.0;
const FOLLOW_CALM: f64 = 4.0;
/// Loudness eased over this many seconds stands for the current section.
const SECTION_SPAN: f64 = 10.0;
/// A passage this much louder or quieter than the section is a new one.
const SECTION_CHANGE: f64 = 0.18;
/// Sections shorter than this don't move the palette.
const SECTION_GAP: f64 = 8.0;
/// How far the palette moves for a new section, and how slowly it gets
/// there, in seconds.
const SECTION_HUE: f64 = 0.18;
const HUE_EASE: f64 = 3.0;
/// The palette's own slow drift, a turn every few minutes.
const HUE_DRIFT: f64 = 0.004;
/// A cross-fade from one look to the next, in seconds; slower with Dim
/// Flashing Lights.
const FADE: f64 = 2.5;
const FADE_CALM: f64 = 5.0;
/// The Journey moves on at a new section once a look has had this long,
/// and after this long anyway.
const JOURNEY_SHORTEST: f64 = 40.0;
const JOURNEY_LONGEST: f64 = 120.0;

/// One frame of a world. Levels are 0 to 1.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct SceneFrame {
    /// The eight bands, eased, lowest first.
    pub bands: Vec<f64>,
    pub bass: f64,
    pub mid: f64,
    pub treble: f64,
    pub energy: f64,
    /// Distance travelled through the world; grows faster when louder.
    pub travel: f64,
    /// A moment of light on a hit, fading over a quarter of a second.
    pub glow: f64,
    /// How far the palette has moved on, in turns (only the fraction
    /// matters).
    pub hue: f64,
    /// Seconds since each shockwave began, newest first; always
    /// [`SHOCK_COUNT`] long, with unused ones at [`SHOCK_LIFE`] and power 0.
    pub shock_ages: Vec<f64>,
    /// How strong each shockwave is.
    pub shock_powers: Vec<f64>,
    /// Whether the frame follows sound (false while it drifts on its own).
    pub hearing: bool,
    /// What to draw, bottom first: one layer, or two while one look
    /// cross-fades into the next.
    pub layers: Vec<SceneLayer>,
    /// The preset being shown (or faded to).
    pub preset_id: String,
}

/// One world to draw over what is below it.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct SceneLayer {
    pub world: SceneWorld,
    /// The palette's twelve terms (`ScenePalette::terms`).
    pub palette: Vec<f64>,
    pub shape: SceneShape,
    /// 0 to 1; the bottom layer is always 1.
    pub opacity: f64,
}

/// What the person has asked for.
#[derive(uniffi::Record, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneComfort {
    /// Dim Flashing Lights.
    pub calm: bool,
    pub reduce_motion: bool,
}

/// Turns the sound's features into scene frames. Call `frame` once a frame
/// from the main thread.
#[derive(uniffi::Object)]
pub struct SceneDirector {
    inner: Mutex<Director>,
}

#[uniffi::export]
impl SceneDirector {
    #[uniffi::constructor]
    pub fn new() -> Self {
        let presets = scene_presets();
        let first = Look {
            preset: 0,
            palette: presets[0].palette,
        };
        Self {
            inner: Mutex::new(Director {
                // The first hit glows and sends a wave at once.
                since_glow: GLOW_GAP,
                since_shock: SHOCK_GAP,
                presets,
                look: first,
                fade: 1.0,
                ..Director::default()
            }),
        }
    }

    /// Shows the preset with this id, cross-fading to it (at once before
    /// the first frame). False, and nothing changes, for an unknown id.
    pub fn choose_preset(&self, id: String) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.presets.iter().position(|p| p.id == id) {
            Some(index) => {
                inner.show(index);
                true
            }
            None => false,
        }
    }

    /// The Journey: move on to the next preset as the music changes
    /// section, or every two minutes.
    pub fn set_journey(&self, on: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.journey = on;
        inner.since_preset = 0.0;
    }

    /// Draws every preset in this palette, or in its own with nothing.
    pub fn set_palette(&self, palette: Option<ScenePalette>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.palette_choice = palette;
        let preset = inner.look.preset;
        inner.show(preset);
    }

    /// The next frame, `seconds` after the last (at most a tenth of a
    /// second counts). `heard` is the signal layer's features, or nothing
    /// while nothing is heard.
    pub fn frame(
        &self,
        heard: Option<SoundFeatures>,
        seconds: f64,
        comfort: SceneComfort,
    ) -> SceneFrame {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.frame(heard.as_ref(), seconds, comfort)
    }
}

impl Default for SceneDirector {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
struct Shock {
    age: f64,
    power: f64,
}

/// A preset in a palette.
#[derive(Clone, Copy, Default, PartialEq)]
struct Look {
    preset: usize,
    palette: ScenePalette,
}

#[derive(Default)]
struct Director {
    time: f64,
    started: bool,
    bands: [f64; BAND_COUNT],
    /// Bass, mid, treble, energy.
    levels: [f64; 4],
    speed: f64,
    travel: f64,
    glow: f64,
    since_glow: f64,
    since_shock: f64,
    shocks: Vec<Shock>,
    /// The analyser's onset count last frame. It counts across sources,
    /// so any growth is a new hit.
    onsets: u64,
    section: f64,
    section_known: bool,
    since_section: f64,
    hue: f64,
    hue_target: f64,
    presets: Vec<ScenePreset>,
    /// What is shown, and what it is fading from until `fade` reaches 1.
    look: Look,
    previous: Option<Look>,
    fade: f64,
    palette_choice: Option<ScenePalette>,
    journey: bool,
    since_preset: f64,
}

impl Director {
    fn frame(
        &mut self,
        heard: Option<&SoundFeatures>,
        seconds: f64,
        comfort: SceneComfort,
    ) -> SceneFrame {
        let dt = if seconds.is_finite() {
            seconds.clamp(0.0, 0.1)
        } else {
            0.0
        };
        self.time += dt;
        let heard = heard.filter(|f| !f.silent);

        // Levels: the sound's, or a drift of their own.
        let (bands, levels) = match heard {
            Some(f) => {
                let mut bands = [0.0; BAND_COUNT];
                for (b, v) in bands.iter_mut().zip(&f.bands) {
                    *b = clean(*v);
                }
                (
                    bands,
                    [
                        clean(f.bass),
                        clean(f.mid),
                        clean(f.treble),
                        clean(f.energy),
                    ],
                )
            }
            None => {
                let mut bands = [0.0; BAND_COUNT];
                for (i, b) in bands.iter_mut().enumerate() {
                    *b = drift(self.time, i as f64 / (BAND_COUNT - 1) as f64);
                }
                let d = |x| drift(self.time, x);
                (bands, [d(0.1), d(0.5), d(0.9), 0.25])
            }
        };
        let (rate, follow) = if comfort.calm {
            (LEVEL_RATE_CALM, FOLLOW_CALM)
        } else {
            (LEVEL_RATE, FOLLOW)
        };
        // The first frame starts from nothing, so the picture fades in.
        let step = if self.started {
            (dt * follow).min(1.0)
        } else {
            0.0
        };
        self.started = true;
        ease_all(&mut self.bands, &bands, step, rate * dt);
        ease_all(&mut self.levels, &levels, step, rate * dt);

        // Travel: louder music moves faster, eased so it never lurches.
        let [bass, _, _, energy] = self.levels;
        let mut target = if heard.is_some() {
            0.12 + 0.9 * energy + 0.4 * bass
        } else {
            0.08
        };
        target *= self.feel(|p| p.motion);
        if comfort.calm {
            target *= 0.6;
        }
        if comfort.reduce_motion {
            target *= 0.2;
        }
        self.speed += (target - self.speed) * (dt * 2.0).min(1.0);
        self.travel += self.speed * dt;

        // Hits: a glow, and a shockwave for the strong ones.
        self.glow *= (-dt / GLOW_FADE).exp();
        self.since_glow += dt;
        self.since_shock += dt;
        for shock in &mut self.shocks {
            shock.age += dt;
        }
        self.shocks.retain(|s| s.age < SHOCK_LIFE);
        if comfort.calm {
            // Dim Flashing Lights turned on mid-effect dims what is
            // already on screen too.
            self.glow = self.glow.min(CALM_GLOW);
            for shock in &mut self.shocks {
                shock.power = shock.power.min(CALM_SHOCK);
            }
        }
        let mut new_hit = false;
        if let Some(f) = heard {
            new_hit = f.onsets > self.onsets;
            self.onsets = f.onsets;
        }
        if new_hit {
            let accent = heard.map_or(0.0, |f| clean(f.accent));
            let gentle = if comfort.calm { CALM_SHOCK } else { 1.0 };
            let punch = self.feel(|p| p.punch);
            if self.since_glow >= GLOW_GAP {
                let flash = if comfort.calm {
                    CALM_GLOW
                } else {
                    ((0.5 + 0.5 * accent) * punch).min(1.0)
                };
                self.glow = self.glow.max(flash);
                self.since_glow = 0.0;
            }
            if accent >= SHOCK_ACCENT && self.since_shock >= SHOCK_GAP {
                let motion = if comfort.reduce_motion { 0.5 } else { 1.0 };
                self.shocks.insert(
                    0,
                    Shock {
                        age: 0.0,
                        power: ((0.35 + 0.65 * accent) * punch).min(1.0) * gentle * motion,
                    },
                );
                self.shocks.truncate(SHOCK_COUNT);
                self.since_shock = 0.0;
            }
        }

        // Sections: a passage much louder or quieter than the music has
        // been moves the palette on.
        self.since_section += dt;
        let mut new_section = false;
        if let Some(f) = heard {
            let loudness = clean(f.loudness);
            if !self.section_known {
                self.section = loudness;
                self.section_known = true;
            }
            self.section += (loudness - self.section) * (dt / SECTION_SPAN).min(1.0);
            if (loudness - self.section).abs() > SECTION_CHANGE && self.since_section >= SECTION_GAP
            {
                self.hue_target += SECTION_HUE;
                self.since_section = 0.0;
                self.section = loudness;
                new_section = true;
            }
        }

        // The Journey, and the cross-fade to a new look.
        self.since_preset += dt;
        if self.journey
            && ((new_section && self.since_preset >= JOURNEY_SHORTEST)
                || self.since_preset >= JOURNEY_LONGEST)
        {
            let next = (self.look.preset + 1) % self.presets.len();
            self.show(next);
        }
        let fade = if comfort.calm { FADE_CALM } else { FADE };
        self.fade = (self.fade + dt / fade).min(1.0);
        if self.fade >= 1.0 {
            self.previous = None;
        }
        self.hue_target += HUE_DRIFT * dt;
        self.hue += (self.hue_target - self.hue) * (dt / HUE_EASE).min(1.0);

        let mut shock_ages = vec![SHOCK_LIFE; SHOCK_COUNT];
        let mut shock_powers = vec![0.0; SHOCK_COUNT];
        for (i, s) in self.shocks.iter().enumerate() {
            shock_ages[i] = s.age;
            shock_powers[i] = s.power;
        }
        let [bass, mid, treble, energy] = self.levels;
        SceneFrame {
            bands: self.bands.to_vec(),
            bass,
            mid,
            treble,
            energy,
            travel: self.travel,
            glow: self.glow,
            hue: self.hue,
            shock_ages,
            shock_powers,
            hearing: heard.is_some(),
            layers: self.layers(),
            preset_id: self.presets[self.look.preset].id.clone(),
        }
    }

    /// Moves to the preset at `index` in the chosen palette, cross-fading
    /// from what is shown. Before the first frame it changes at once.
    fn show(&mut self, index: usize) {
        let preset = &self.presets[index];
        let look = Look {
            preset: index,
            palette: self.palette_choice.unwrap_or(preset.palette),
        };
        self.since_preset = 0.0;
        if look == self.look {
            return;
        }
        if !self.started {
            self.look = look;
            self.previous = None;
            self.fade = 1.0;
            return;
        }
        // Fade from whichever look is showing more; the other was at most
        // half visible.
        if self.previous.is_none() || self.fade >= 0.5 {
            self.previous = Some(self.look);
        }
        self.look = look;
        self.fade = 0.0;
    }

    /// A preset's feel, blended across a cross-fade.
    fn feel(&self, of: impl Fn(&ScenePreset) -> f64) -> f64 {
        let now = of(&self.presets[self.look.preset]);
        match self.previous {
            Some(before) => {
                let then = of(&self.presets[before.preset]);
                then + (now - then) * smooth(self.fade)
            }
            None => now,
        }
    }

    fn layers(&self) -> Vec<SceneLayer> {
        let layer = |look: Look, opacity: f64| {
            let preset = &self.presets[look.preset];
            SceneLayer {
                world: preset.world,
                palette: look.palette.terms().to_vec(),
                shape: preset.shape,
                opacity,
            }
        };
        match self.previous {
            Some(before) => vec![layer(before, 1.0), layer(self.look, smooth(self.fade))],
            None => vec![layer(self.look, 1.0)],
        }
    }
}

/// 0 to 1, easing in and out.
fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// A level from 0 to 1, with nonsense as 0.
fn clean(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// A level that drifts on its own, `fraction` of the way from the lowest
/// band to the highest.
fn drift(time: f64, fraction: f64) -> f64 {
    0.35 + 0.15 * (time * 0.4 + fraction * 6.0).sin()
}

/// Moves each value a `step` of the way to its target, never more than
/// `most`.
fn ease_all(values: &mut [f64], targets: &[f64], step: f64, most: f64) {
    for (v, t) in values.iter_mut().zip(targets) {
        *v += ((t - *v) * step).clamp(-most, most);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    fn heard(level: f64, onsets: u64, accent: f64) -> SoundFeatures {
        heard_at(level, onsets, accent, 0.0)
    }

    fn heard_at(level: f64, onsets: u64, accent: f64, seconds: f64) -> SoundFeatures {
        SoundFeatures {
            bands: vec![level; BAND_COUNT],
            bass: level,
            mid: level,
            treble: level,
            energy: level,
            loudness: level,
            onset: 0.0,
            accent,
            onsets,
            tempo_bpm: 0.0,
            pulse_hz: 0.0,
            pulse_phase: 0.0,
            silent: false,
            seconds,
        }
    }

    /// Plays `seconds` of frames, with a hit of `accent` every `every`
    /// seconds, and returns every frame.
    fn play(
        d: &SceneDirector,
        seconds: f64,
        level: f64,
        every: Option<f64>,
        accent: f64,
        comfort: SceneComfort,
    ) -> Vec<SceneFrame> {
        let mut onsets = 0;
        let mut since = 0.0;
        let mut frames = Vec::new();
        let mut t = 0.0;
        while t < seconds {
            if let Some(every) = every {
                since += FRAME;
                if since >= every {
                    since -= every;
                    onsets += 1;
                }
            }
            frames.push(d.frame(Some(heard_at(level, onsets, accent, t)), FRAME, comfort));
            t += FRAME;
        }
        frames
    }

    fn live(frame: &SceneFrame) -> usize {
        frame.shock_powers.iter().filter(|p| **p > 0.0).count()
    }

    #[test]
    fn drifts_when_nothing_is_heard() {
        let d = SceneDirector::new();
        let mut last = d.frame(None, FRAME, SceneComfort::default());
        for _ in 0..600 {
            last = d.frame(None, FRAME, SceneComfort::default());
        }
        assert!(!last.hearing);
        assert!(
            last.bands.iter().all(|b| (0.15..=0.55).contains(b)),
            "{last:?}"
        );
        assert_eq!(live(&last), 0);
        assert!(last.travel > 0.3 && last.travel < 1.5, "{}", last.travel);
        assert_eq!(last.shock_ages.len(), SHOCK_COUNT);
    }

    #[test]
    fn strong_hits_send_shockwaves_that_fade() {
        let d = SceneDirector::new();
        let frames = play(&d, 4.0, 0.6, Some(0.5), 1.0, SceneComfort::default());
        let most = frames.iter().map(live).max().unwrap();
        assert_eq!(most, SHOCK_COUNT);
        let last = frames.last().unwrap();
        assert!(last.shock_ages[0] < 0.5, "{last:?}");
        assert!(
            last.shock_ages.windows(2).all(|w| w[0] <= w[1]),
            "newest first: {last:?}"
        );
        // Then silence of hits: every wave dies out.
        let after = play(
            &d,
            SHOCK_LIFE + 0.2,
            0.6,
            None,
            1.0,
            SceneComfort::default(),
        );
        assert_eq!(live(after.last().unwrap()), 0);
    }

    #[test]
    fn quiet_ticks_glow_but_send_no_shockwaves() {
        let d = SceneDirector::new();
        let frames = play(&d, 3.0, 0.6, Some(0.5), 0.1, SceneComfort::default());
        assert!(frames.iter().all(|f| live(f) == 0));
        assert!(frames.iter().any(|f| f.glow > 0.4));
    }

    #[test]
    fn fast_hits_are_spaced_out() {
        let d = SceneDirector::new();
        // Ten hits a second, every one strong.
        let frames = play(&d, 2.0, 0.6, Some(0.1), 1.0, SceneComfort::default());
        let last = frames.last().unwrap();
        for pair in last.shock_ages.windows(2) {
            assert!(pair[1] - pair[0] >= SHOCK_GAP - 1e-9, "{last:?}");
        }
        // The glow comes back at most three times a second.
        let rises = frames
            .windows(2)
            .filter(|w| w[1].glow > w[0].glow + 0.05)
            .count();
        assert!(rises <= 7, "{rises} glows in 2 s");
    }

    #[test]
    fn louder_music_travels_faster() {
        let quiet = SceneDirector::new();
        let loud = SceneDirector::new();
        let q = play(&quiet, 5.0, 0.1, None, 0.0, SceneComfort::default());
        let l = play(&loud, 5.0, 0.9, None, 0.0, SceneComfort::default());
        let (q, l) = (q.last().unwrap().travel, l.last().unwrap().travel);
        assert!(l > q * 2.5, "quiet {q}, loud {l}");
    }

    #[test]
    fn dim_flashing_lights_keeps_everything_gentle() {
        let calm = SceneComfort {
            calm: true,
            reduce_motion: false,
        };
        let d = SceneDirector::new();
        let frames = play(&d, 3.0, 1.0, Some(0.5), 1.0, calm);
        assert!(frames.iter().all(|f| f.glow <= 0.15 + 1e-9));
        assert!(frames
            .iter()
            .all(|f| f.shock_powers.iter().all(|p| *p <= 0.25 + 1e-9)));
        // The levels climb from nothing at no more than 0.4 a second.
        assert!(frames[59].bass <= 0.4 + 1e-6, "{}", frames[59].bass);
    }

    #[test]
    fn a_new_section_moves_the_palette_and_a_steady_one_barely_does() {
        let d = SceneDirector::new();
        let steady = play(&d, 30.0, 0.5, Some(0.5), 0.5, SceneComfort::default());
        let before = steady.last().unwrap().hue;
        assert!(before < 0.2, "steady music moved the palette to {before}");
        let louder = play(&d, 6.0, 0.95, Some(0.5), 0.5, SceneComfort::default());
        let after = louder.last().unwrap().hue;
        assert!(after - before > 0.12, "{before} -> {after}");
    }

    #[test]
    fn the_first_hit_counts_and_the_count_runs_across_sources() {
        let d = SceneDirector::new();
        let calm = SceneComfort::default();
        // Nothing heard, then a first snapshot that already holds a hit.
        d.frame(None, FRAME, calm);
        let f = d.frame(Some(heard_at(0.5, 1, 1.0, 0.2)), FRAME, calm);
        assert_eq!(live(&f), 1);
        assert!(f.glow > 0.9, "{f:?}");
        // The same snapshot again is not a new hit.
        for _ in 0..20 {
            let f = d.frame(Some(heard_at(0.5, 1, 1.0, 0.2)), FRAME, calm);
            assert_eq!(live(&f), 1);
        }
        // The next hit, whichever source it comes from, adds to the count.
        let f = d.frame(Some(heard_at(0.5, 2, 1.0, 0.25)), FRAME, calm);
        assert_eq!(live(&f), 2);
    }

    #[test]
    fn dim_flashing_lights_dims_what_is_already_on_screen() {
        let d = SceneDirector::new();
        let f = d.frame(
            Some(heard_at(0.5, 1, 1.0, 0.1)),
            FRAME,
            SceneComfort::default(),
        );
        assert!(f.glow > 0.9 && f.shock_powers[0] > 0.9, "{f:?}");
        let calm = SceneComfort {
            calm: true,
            reduce_motion: false,
        };
        let g = d.frame(Some(heard_at(0.5, 1, 1.0, 0.1)), FRAME, calm);
        assert!(g.glow <= CALM_GLOW + 1e-9, "{g:?}");
        assert!(g.shock_powers[0] <= CALM_SHOCK + 1e-9, "{g:?}");
        // The wave carries on where it was rather than starting again.
        assert!(g.shock_ages[0] > f.shock_ages[0]);
    }

    #[test]
    fn nonsense_is_harmless() {
        let d = SceneDirector::new();
        let mut f = heard(f64::NAN, 0, f64::INFINITY);
        f.bands = vec![f64::NAN; 3];
        let frame = d.frame(Some(f), f64::NAN, SceneComfort::default());
        assert!(frame.bands.iter().all(|b| b.is_finite()));
        assert_eq!(frame.bands.len(), BAND_COUNT);
        let frame = d.frame(None, 1e9, SceneComfort::default());
        assert!(frame.travel.is_finite() && frame.travel < 1.0);
    }

    fn run(
        d: &SceneDirector,
        seconds: f64,
        heard: Option<SoundFeatures>,
        comfort: SceneComfort,
    ) -> SceneFrame {
        let mut last = d.frame(heard.clone(), FRAME, comfort);
        let mut t = FRAME;
        while t < seconds {
            last = d.frame(heard.clone(), FRAME, comfort);
            t += FRAME;
        }
        last
    }

    #[test]
    fn a_chosen_preset_fades_in_over_the_last() {
        let d = SceneDirector::new();
        let first = d.frame(None, FRAME, SceneComfort::default());
        assert_eq!(first.preset_id, "lotus");
        assert_eq!(first.layers.len(), 1);
        assert_eq!(first.layers[0].world, SceneWorld::Bloom);

        assert!(d.choose_preset("hyperspace".into()));
        let fading = run(&d, 1.25, None, SceneComfort::default());
        assert_eq!(fading.preset_id, "hyperspace");
        assert_eq!(fading.layers.len(), 2);
        assert_eq!(fading.layers[0].world, SceneWorld::Bloom);
        assert_eq!(fading.layers[0].opacity, 1.0);
        assert_eq!(fading.layers[1].world, SceneWorld::Tunnel);
        assert!((0.3..0.7).contains(&fading.layers[1].opacity), "{fading:?}");

        let done = run(&d, 1.5, None, SceneComfort::default());
        assert_eq!(done.layers.len(), 1);
        assert_eq!(done.layers[0].world, SceneWorld::Tunnel);
        assert_eq!(
            done.layers[0].palette,
            ScenePalette::Spectrum.terms().to_vec()
        );
    }

    #[test]
    fn a_preset_chosen_before_the_first_frame_shows_at_once() {
        let d = SceneDirector::new();
        assert!(d.choose_preset("nebula".into()));
        assert!(!d.choose_preset("no-such-look".into()));
        let first = d.frame(None, FRAME, SceneComfort::default());
        assert_eq!(first.preset_id, "nebula");
        assert_eq!(first.layers.len(), 1);
        assert_eq!(first.layers[0].world, SceneWorld::Flow);
    }

    #[test]
    fn a_chosen_palette_fades_in_and_applies_to_every_preset() {
        let d = SceneDirector::new();
        d.frame(None, FRAME, SceneComfort::default());
        d.set_palette(Some(ScenePalette::Ember));
        let fading = run(&d, 0.5, None, SceneComfort::default());
        assert_eq!(fading.layers.len(), 2);
        assert_eq!(
            fading.layers[1].palette,
            ScenePalette::Ember.terms().to_vec()
        );
        d.choose_preset("hyperspace".into());
        let done = run(&d, 3.0, None, SceneComfort::default());
        assert_eq!(done.layers[0].palette, ScenePalette::Ember.terms().to_vec());
        d.set_palette(None);
        let own = run(&d, 3.0, None, SceneComfort::default());
        assert_eq!(
            own.layers[0].palette,
            ScenePalette::Spectrum.terms().to_vec()
        );
    }

    #[test]
    fn dim_flashing_lights_fades_more_slowly() {
        let calm = SceneComfort {
            calm: true,
            reduce_motion: false,
        };
        let d = SceneDirector::new();
        d.frame(None, FRAME, calm);
        d.choose_preset("hyperspace".into());
        let fading = run(&d, 3.0, None, calm);
        assert_eq!(fading.layers.len(), 2, "{fading:?}");
    }

    #[test]
    fn the_journey_moves_on_at_a_new_section_once_a_look_has_had_its_time() {
        let d = SceneDirector::new();
        d.set_journey(true);
        let comfort = SceneComfort::default();
        // A change of section ten seconds in is too soon.
        run(&d, 10.0, Some(heard(0.2, 0, 0.0)), comfort);
        let early = run(&d, 2.0, Some(heard(0.9, 0, 0.0)), comfort);
        assert_eq!(early.preset_id, "lotus");
        // A later one, after the music has settled, moves on.
        run(&d, 40.0, Some(heard(0.2, 0, 0.0)), comfort);
        let later = run(&d, 2.0, Some(heard(0.9, 0, 0.0)), comfort);
        assert_eq!(later.preset_id, "hyperspace");
    }

    #[test]
    fn the_journey_moves_on_anyway_after_two_minutes_and_stays_put_when_off() {
        let d = SceneDirector::new();
        let still = run(&d, 130.0, None, SceneComfort::default());
        assert_eq!(still.preset_id, "lotus");
        d.set_journey(true);
        let on = run(&d, 121.0, None, SceneComfort::default());
        assert_eq!(on.preset_id, "hyperspace");
    }

    #[test]
    fn a_calmer_preset_travels_more_slowly() {
        let travel = |id: &str| {
            let d = SceneDirector::new();
            d.choose_preset(id.into());
            run(&d, 10.0, Some(heard(0.6, 0, 0.0)), SceneComfort::default()).travel
        };
        assert!(travel("hyperspace") > travel("lotus"));
        assert!(travel("lotus") > travel("deep-dive"));
    }
}
