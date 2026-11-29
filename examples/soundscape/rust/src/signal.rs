//! The signal layer (`docs/visual-engine.md`): what the visuals hear.
//!
//! One [`SoundAnalyser`] takes mono samples from whatever is playing (a
//! stretch, a song, a take) and turns them into a small record of
//! features, each 0 to 1: eight frequency bands, bass, mid, treble, energy,
//! relative loudness, onsets and their accent, and a tempo with a beat
//! phase. Scenes read features, never samples, so the same scene works for
//! every source.
//!
//! Everything runs on the sample clock: the same samples give the same
//! features however they are split into pushes, so tests feed synthetic
//! sound (clicks at a known tempo, tones) and check the answers exactly.
//!
//! The methods are the standard published ones, written here from the
//! papers rather than from any library: spectral flux on log magnitudes,
//! peak-picked against a moving median with a minimum gap (Bello et al.,
//! "A Tutorial on Onset Detection in Music Signals", 2005), and tempo from
//! the autocorrelation of the onset envelope with a gentle preference for
//! moderate tempos (Davies and Plumbley, 2004; Ellis, 2007).

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::Mutex;

use crate::stretch::Fft;

/// Samples in one analysis window, and the step between windows.
const WINDOW: usize = 1024;
const HOP: usize = 512;
/// Frequency bands, spaced evenly in pitch from 40 Hz to 16 kHz.
pub const BAND_COUNT: usize = 8;
const LOWEST_HZ: f64 = 40.0;
const HIGHEST_HZ: f64 = 16_000.0;
/// Below this RMS (about -60 dBFS) a window is silence.
const SILENCE: f64 = 0.001;
/// Silence for this long counts as nothing playing.
const SILENT_AFTER: f64 = 1.0;
/// How far below its recent peak a level reads as nothing, in dB.
const RANGE_DB: f64 = 30.0;
/// The quietest a peak may fall to, in dB, so faint noise isn't lifted up.
const PEAK_FLOOR_DB: f64 = -50.0;
/// How long a peak takes to fade towards the present level, in seconds.
const PEAK_FADE: f64 = 4.0;
/// Seconds of flux behind the moving median.
const MEDIAN_SPAN: f64 = 0.5;
/// An onset stands this far above the median.
const ONSET_RATIO: f64 = 1.5;
const ONSET_MARGIN: f64 = 0.02;
/// The shortest gap between two onsets, in seconds.
const MIN_ONSET_GAP: f64 = 0.1;
/// How fast the onset flash fades, in seconds.
const ONSET_FADE: f64 = 0.15;
/// Seconds of onset envelope the tempo is read from, the least it needs,
/// and how often it is read again.
const TEMPO_SPAN: f64 = 8.0;
const TEMPO_NEEDS: f64 = 4.0;
const TEMPO_EVERY: f64 = 0.5;
const SLOWEST_BPM: f64 = 60.0;
const FASTEST_BPM: f64 = 180.0;
/// The tempo the reading leans towards when two are equally likely.
const LIKELY_BPM: f64 = 120.0;
/// How regular the onsets must be to trust a tempo.
const CONFIDENT: f64 = 0.3;
/// A tempo is dropped after this long without a confident reading.
const TEMPO_LOST_AFTER: f64 = 2.0;
/// The fastest pulse the picture shows, give or take 5% (WCAG 2.3.1 allows
/// three flashes a second; this keeps well under it).
pub const MAX_PULSE_HZ: f64 = 2.0;

/// What the sound is doing now; every level is 0 to 1.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct SoundFeatures {
    /// Each band's level against its own recent peak, lowest first.
    pub bands: Vec<f64>,
    /// About 40 to 180 Hz, 180 Hz to 1.7 kHz, and 1.7 to 16 kHz.
    pub bass: f64,
    pub mid: f64,
    pub treble: f64,
    /// The overall level, quick to rise and slower to fall.
    pub energy: f64,
    /// The overall level eased over about a second: quiet and loud passages.
    pub loudness: f64,
    /// 1 on an onset (a note or a drum hit), fading over a fraction of a
    /// second.
    pub onset: f64,
    /// How strong the last onset was against recent ones.
    pub accent: f64,
    /// Onsets heard since the analyser was made, across resets and new
    /// sources, so a count that grows always means a new hit.
    pub onsets: u64,
    /// Beats a minute, 0 while there's no steady beat.
    pub tempo_bpm: f64,
    /// How fast the picture may pulse with the beat: the tempo halved until
    /// it is at most 2 a second, so it falls on every beat, every second
    /// beat and so on. 0 with no tempo.
    pub pulse_hz: f64,
    /// Where the pulse is, 0 to 1, 0 on the beat.
    pub pulse_phase: f64,
    /// Nothing heard for a second.
    pub silent: bool,
    /// Seconds of sound analysed (the sample clock).
    pub seconds: f64,
}

impl SoundFeatures {
    fn quiet() -> Self {
        Self {
            bands: vec![0.0; BAND_COUNT],
            bass: 0.0,
            mid: 0.0,
            treble: 0.0,
            energy: 0.0,
            loudness: 0.0,
            onset: 0.0,
            accent: 0.0,
            onsets: 0,
            tempo_bpm: 0.0,
            pulse_hz: 0.0,
            pulse_phase: 0.0,
            silent: true,
            seconds: 0.0,
        }
    }
}

/// Listens to whatever is playing and says what the visuals should know.
/// Push samples from a background queue; read features once a frame.
#[derive(uniffi::Object)]
pub struct SoundAnalyser {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    analyser: Option<Analyser>,
    /// Onsets heard by analysers since replaced.
    earlier_onsets: u64,
}

impl Inner {
    /// Starts afresh, keeping count of the onsets heard so far.
    fn replace(&mut self, analyser: Option<Analyser>) {
        if let Some(old) = self.analyser.take() {
            self.earlier_onsets += old.features.onsets;
        }
        self.analyser = analyser;
    }
}

#[uniffi::export]
impl SoundAnalyser {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Mono samples, oldest first. A new sample rate starts afresh;
    /// samples that aren't numbers count as silence.
    pub fn push(&self, samples: Vec<f32>, sample_rate: u32) {
        if sample_rate == 0 {
            return;
        }
        let mut inner = self.lock();
        if inner.analyser.as_ref().map(|a| a.rate) != Some(sample_rate) {
            inner.replace(Some(Analyser::new(sample_rate)));
        }
        if let Some(analyser) = inner.analyser.as_mut() {
            analyser.push(&samples);
        }
    }

    pub fn features(&self) -> SoundFeatures {
        let inner = self.lock();
        let mut features = inner
            .analyser
            .as_ref()
            .map(|a| a.features.clone())
            .unwrap_or_else(SoundFeatures::quiet);
        features.onsets += inner.earlier_onsets;
        features
    }

    /// Forgets everything heard, for a new source.
    pub fn reset(&self) {
        self.lock().replace(None);
    }
}

impl Default for SoundAnalyser {
    fn default() -> Self {
        Self::new()
    }
}

impl SoundAnalyser {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Eases towards a target, faster up than down.
#[derive(Clone, Copy, Default)]
struct Smooth {
    value: f64,
}

impl Smooth {
    fn update(&mut self, target: f64, dt: f64, attack: f64, release: f64) -> f64 {
        let time = if target > self.value { attack } else { release };
        self.value += (target - self.value) * (1.0 - (-dt / time).exp());
        self.value
    }
}

/// A level against its own recent peak: the peak jumps up at once and
/// fades towards the present over [`PEAK_FADE`] seconds.
#[derive(Clone, Copy)]
struct Relative {
    peak: f64,
}

impl Relative {
    fn new() -> Self {
        Self {
            peak: PEAK_FLOOR_DB,
        }
    }

    fn update(&mut self, db: f64, dt: f64) -> f64 {
        if db > self.peak {
            self.peak = db;
        } else {
            self.peak += (db - self.peak) * (1.0 - (-dt / PEAK_FADE).exp());
        }
        self.peak = self.peak.max(PEAK_FLOOR_DB);
        (1.0 - (self.peak - db) / RANGE_DB).clamp(0.0, 1.0)
    }
}

struct Analyser {
    rate: u32,
    /// Seconds between two windows.
    dt: f64,
    pending: Vec<f64>,
    fft: Fft,
    hann: Vec<f64>,
    /// The highest FFT bin looked at, and each band's bins.
    top_bin: usize,
    band_bins: Vec<(usize, usize)>,
    previous_log: Vec<f64>,
    band_levels: [Relative; BAND_COUNT],
    band_smooth: [Smooth; BAND_COUNT],
    energy_level: Relative,
    energy_smooth: Smooth,
    loudness_smooth: Smooth,
    /// Recent flux values, for the moving median.
    flux_history: VecDeque<f64>,
    /// Flux two windows ago and one window ago.
    flux_before: [f64; 2],
    since_onset: f64,
    onset: f64,
    accent: f64,
    strongest: f64,
    /// The onset envelope (flux above the median), for the tempo.
    envelope: VecDeque<f64>,
    since_tempo_read: f64,
    since_confident: f64,
    tempo: f64,
    /// A different tempo seen once; it takes over if seen again.
    candidate: Option<f64>,
    /// Where the beat is, 0 to 1, and how many beats have passed.
    phase: f64,
    beats: u64,
    /// Onsets in a row that fell between beats.
    off_beat: u32,
    silent_for: f64,
    features: SoundFeatures,
}

impl Analyser {
    fn new(rate: u32) -> Self {
        let rate_f = rate as f64;
        let bin_hz = rate_f / WINDOW as f64;
        let highest = HIGHEST_HZ.min(rate_f / 2.0 * 0.95);
        let top_bin = ((highest / bin_hz) as usize).clamp(2, WINDOW / 2);
        let band_bins = (0..BAND_COUNT)
            .map(|b| {
                let edge =
                    |i: usize| LOWEST_HZ * (highest / LOWEST_HZ).powf(i as f64 / BAND_COUNT as f64);
                let low = ((edge(b) / bin_hz).round() as usize).max(1);
                let high = ((edge(b + 1) / bin_hz).round() as usize).max(low + 1);
                (low, high.min(top_bin + 1))
            })
            .collect();
        let hann = (0..WINDOW)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / WINDOW as f64).cos())
            .collect();
        Self {
            rate,
            dt: HOP as f64 / rate_f,
            pending: Vec::with_capacity(WINDOW * 2),
            fft: Fft::new(WINDOW),
            hann,
            top_bin,
            band_bins,
            previous_log: vec![0.0; WINDOW / 2 + 1],
            band_levels: [Relative::new(); BAND_COUNT],
            band_smooth: [Smooth::default(); BAND_COUNT],
            energy_level: Relative::new(),
            energy_smooth: Smooth::default(),
            loudness_smooth: Smooth::default(),
            flux_history: VecDeque::new(),
            flux_before: [0.0; 2],
            since_onset: MIN_ONSET_GAP,
            onset: 0.0,
            accent: 0.0,
            strongest: 0.0,
            envelope: VecDeque::new(),
            since_tempo_read: 0.0,
            since_confident: TEMPO_LOST_AFTER,
            tempo: 0.0,
            candidate: None,
            phase: 0.0,
            beats: 0,
            off_beat: 0,
            silent_for: SILENT_AFTER,
            features: SoundFeatures::quiet(),
        }
    }

    fn push(&mut self, samples: &[f32]) {
        for &s in samples {
            self.pending
                .push(if s.is_finite() { s as f64 } else { 0.0 });
            if self.pending.len() == WINDOW {
                self.window();
                self.pending.drain(..HOP);
            }
        }
    }

    /// One analysis window: the newest [`WINDOW`] samples.
    fn window(&mut self) {
        let dt = self.dt;
        let rms = (self.pending.iter().map(|s| s * s).sum::<f64>() / WINDOW as f64).sqrt();
        let silent = rms < SILENCE;
        self.silent_for = if silent { self.silent_for + dt } else { 0.0 };

        // The spectrum, in amplitude (a full-scale sine reads about 1).
        let mut re: Vec<f64> = self
            .pending
            .iter()
            .zip(&self.hann)
            .map(|(s, w)| s * w)
            .collect();
        let mut im = vec![0.0; WINDOW];
        self.fft.forward(&mut re, &mut im);
        let scale = 4.0 / WINDOW as f64;
        let magnitude: Vec<f64> = (0..=self.top_bin)
            .map(|k| re[k].hypot(im[k]) * scale)
            .collect();

        // Bands and energy, each against its own recent peak.
        let mut bands = Vec::with_capacity(BAND_COUNT);
        for (b, &(low, high)) in self.band_bins.iter().enumerate() {
            let power: f64 = magnitude[low..high].iter().map(|m| m * m).sum();
            let level = if silent {
                0.0
            } else {
                self.band_levels[b].update(10.0 * (power + 1e-12).log10(), dt)
            };
            bands.push(self.band_smooth[b].update(level, dt, 0.03, 0.25));
        }
        let level = if silent {
            0.0
        } else {
            self.energy_level.update(20.0 * (rms + 1e-12).log10(), dt)
        };
        let energy = self.energy_smooth.update(level, dt, 0.02, 0.3);
        let loudness = self.loudness_smooth.update(level, dt, 1.0, 1.0);

        // Spectral flux: how much louder each bin got, on a log scale.
        let mut flux = 0.0;
        for (k, m) in magnitude.iter().enumerate().skip(1) {
            let log = (1.0 + 1000.0 * m).ln();
            flux += (log - self.previous_log[k]).max(0.0);
            self.previous_log[k] = log;
        }
        flux /= self.top_bin as f64;
        let median = median(&self.flux_history);
        self.flux_history.push_back(flux);
        while self.flux_history.len() as f64 * dt > MEDIAN_SPAN {
            self.flux_history.pop_front();
        }

        // An onset is a peak of the flux, one window back, well above the
        // median and not too soon after the last.
        self.onset *= (-dt / ONSET_FADE).exp();
        self.since_onset += dt;
        let [two_back, one_back] = self.flux_before;
        let threshold = ONSET_RATIO * median + ONSET_MARGIN;
        let is_onset = one_back > two_back
            && one_back >= flux
            && one_back > threshold
            && self.since_onset >= MIN_ONSET_GAP
            && self.silent_for == 0.0;
        if is_onset {
            let strength = one_back - median;
            self.strongest = self.strongest.max(strength);
            self.accent = (strength / self.strongest).clamp(0.0, 1.0);
            self.onset = 1.0;
            self.since_onset = dt;
            self.lock_phase();
        }
        self.strongest *= (-dt / 8.0).exp();
        self.flux_before = [one_back, flux];

        // Tempo from the envelope's regularity.
        self.envelope.push_back((flux - median).max(0.0));
        while self.envelope.len() as f64 * dt > TEMPO_SPAN {
            self.envelope.pop_front();
        }
        self.since_tempo_read += dt;
        self.since_confident += dt;
        if self.since_tempo_read >= TEMPO_EVERY && self.envelope.len() as f64 * dt >= TEMPO_NEEDS {
            self.since_tempo_read = 0.0;
            self.read_tempo();
        }
        if self.since_confident > TEMPO_LOST_AFTER || self.silent_for >= SILENT_AFTER {
            self.tempo = 0.0;
            self.candidate = None;
        }
        if self.tempo > 0.0 {
            self.phase += dt * self.tempo / 60.0;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.beats += 1;
            }
        }

        let (pulse_hz, pulse_phase) = self.pulse();
        let third = |range: std::ops::Range<usize>| {
            let n = range.len() as f64;
            bands[range].iter().sum::<f64>() / n
        };
        self.features = SoundFeatures {
            bass: third(0..2),
            mid: third(2..5),
            treble: third(5..BAND_COUNT),
            bands,
            energy,
            loudness,
            onset: self.onset,
            accent: self.accent,
            onsets: self.features.onsets + u64::from(is_onset),
            tempo_bpm: self.tempo,
            pulse_hz,
            pulse_phase,
            silent: self.silent_for >= SILENT_AFTER,
            seconds: self.features.seconds + dt,
        };
    }

    /// Nudges the beat towards an onset that falls near it; onsets between
    /// beats are left alone.
    fn lock_phase(&mut self) {
        if self.tempo <= 0.0 {
            return;
        }
        // The onset was one window back.
        let at = self.phase - self.dt * self.tempo / 60.0;
        let error = at - at.round();
        if error.abs() < 0.25 {
            self.off_beat = 0;
            self.phase -= error * 0.3;
            if self.phase < 0.0 {
                self.phase += 1.0;
                self.beats = self.beats.saturating_sub(1);
            }
        } else {
            // Onsets keep landing between beats: the beat is in the wrong
            // place, so start it again on this one.
            self.off_beat += 1;
            if self.off_beat >= 4 {
                self.anchor();
            }
        }
    }

    /// Puts the beat on the last onset.
    fn anchor(&mut self) {
        self.off_beat = 0;
        self.phase = (self.since_onset * self.tempo / 60.0).fract();
    }

    fn read_tempo(&mut self) {
        let rate = 1.0 / self.dt;
        let n = self.envelope.len();
        // Blurred a little, so a beat that falls between two windows still
        // lines up with itself.
        let raw: Vec<f64> = self.envelope.iter().copied().collect();
        let blurred: Vec<f64> = (0..n)
            .map(|i| {
                let at = |j: isize| raw[j.clamp(0, n as isize - 1) as usize];
                let i = i as isize;
                0.25 * at(i - 1) + 0.5 * at(i) + 0.25 * at(i + 1)
            })
            .collect();
        let mean = blurred.iter().sum::<f64>() / n as f64;
        let e: Vec<f64> = blurred.iter().map(|v| v - mean).collect();
        let zero: f64 = e.iter().map(|v| v * v).sum();
        if zero <= 1e-12 {
            return;
        }
        let shortest = (60.0 / FASTEST_BPM * rate).floor().max(1.0) as usize;
        let longest = ((60.0 / SLOWEST_BPM * rate).ceil() as usize).min(n / 2);
        if longest <= shortest + 1 {
            return;
        }
        let correlation =
            |lag: usize| -> f64 { e[lag..].iter().zip(&e).map(|(a, b)| a * b).sum::<f64>() / zero };
        let scores: Vec<f64> = (shortest - 1..=longest + 1).map(correlation).collect();
        let mut best = None;
        let mut best_score = f64::MIN;
        for lag in shortest..=longest {
            let i = lag - (shortest - 1);
            let bpm = 60.0 * rate / lag as f64;
            let lean = (bpm / LIKELY_BPM).log2() / 0.9;
            let score = scores[i] * (-0.5 * lean * lean).exp();
            if score > best_score {
                best_score = score;
                best = Some(i);
            }
        }
        let Some(i) = best else { return };
        let confidence = scores[i];
        if confidence < CONFIDENT {
            return;
        }
        // Between whole windows: the peak of a parabola through three.
        let (a, b, c) = (scores[i - 1], scores[i], scores[i + 1]);
        let bend = a - 2.0 * b + c;
        let offset = if bend < 0.0 {
            (0.5 * (a - c) / bend).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        let lag = (i + shortest - 1) as f64 + offset;
        let bpm = 60.0 * rate / lag;
        self.since_confident = 0.0;
        let close = |x: f64, y: f64| (x / y - 1.0).abs() < 0.05;
        if self.tempo <= 0.0 || self.candidate.is_some_and(|c| close(bpm, c)) {
            // A new tempo starts on the last onset.
            self.tempo = bpm;
            self.candidate = None;
            self.anchor();
        } else if close(bpm, self.tempo) {
            self.tempo += (bpm - self.tempo) * 0.3;
            self.candidate = None;
        } else {
            self.candidate = Some(bpm);
        }
    }

    /// The tempo's beat rate halved until it is at most [`MAX_PULSE_HZ`],
    /// and where that slower pulse is.
    fn pulse(&self) -> (f64, f64) {
        if self.tempo <= 0.0 {
            return (0.0, 0.0);
        }
        let mut hz = self.tempo / 60.0;
        let mut every = 1u64;
        // A little over 2 still counts as 2, so a tempo hovering around
        // 120 doesn't flip the pulse between once and twice a second.
        while hz > MAX_PULSE_HZ * 1.05 {
            hz /= 2.0;
            every *= 2;
        }
        let phase = ((self.beats % every) as f64 + self.phase) / every as f64;
        (hz, phase)
    }
}

fn median(values: &VecDeque<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = values.iter().copied().collect();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// A short burst of noise every beat, like a drum machine.
    fn clicks(bpm: f64, seconds: f64) -> Vec<f32> {
        let total = (seconds * RATE as f64) as usize;
        let every = 60.0 / bpm * RATE as f64;
        let mut seed = 1u64;
        let mut out = vec![0.0f32; total];
        let mut beat = 0.0;
        while (beat as usize) < total {
            let start = beat as usize;
            for (i, s) in out[start..(start + 2400).min(total)].iter_mut().enumerate() {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let noise = ((seed >> 33) as f64 / (1u64 << 31) as f64) - 1.0;
                *s = (noise * 0.5 * (-(i as f64) / 400.0).exp()) as f32;
            }
            beat += every;
        }
        out
    }

    fn tone(hz: f64, seconds: f64, amplitude: f64) -> Vec<f32> {
        (0..(seconds * RATE as f64) as usize)
            .map(|i| (amplitude * (2.0 * PI * hz * i as f64 / RATE as f64).sin()) as f32)
            .collect()
    }

    /// Counts the onsets while feeding `samples` in pushes of `chunk`.
    fn listen(a: &SoundAnalyser, samples: &[f32], chunk: usize) -> usize {
        let mut onsets = 0;
        let mut was = 0.0;
        for part in samples.chunks(chunk) {
            a.push(part.to_vec(), RATE);
            let now = a.features().onset;
            if now == 1.0 && was != 1.0 {
                onsets += 1;
            }
            was = now;
        }
        onsets
    }

    #[test]
    fn silence_is_silent() {
        let a = SoundAnalyser::new();
        assert_eq!(a.features(), SoundFeatures::quiet());
        a.push(vec![0.0; RATE as usize * 3], RATE);
        let f = a.features();
        assert!(f.silent);
        assert_eq!(f.energy, 0.0);
        assert_eq!(f.onset, 0.0);
        assert_eq!(f.tempo_bpm, 0.0);
        assert!((f.seconds - 3.0).abs() < 0.02, "{}", f.seconds);
    }

    #[test]
    fn clicks_are_onsets() {
        let a = SoundAnalyser::new();
        // 2 a second for 8 seconds, pushed in small pieces so each onset
        // can be seen.
        let onsets = listen(&a, &clicks(120.0, 8.0), 256);
        assert!((15..=16).contains(&onsets), "{onsets} onsets");
        assert!(!a.features().silent);
        assert_eq!(a.features().onsets, onsets as u64);
        // A new source starts the analysis afresh but not the count.
        a.reset();
        assert_eq!(a.features().onsets, onsets as u64);
        listen(&a, &clicks(120.0, 2.0), 256);
        assert!(a.features().onsets > onsets as u64);
    }

    #[test]
    fn a_steady_tone_has_no_onsets_after_it_starts() {
        let a = SoundAnalyser::new();
        let onsets = listen(&a, &tone(440.0, 4.0, 0.3), 256);
        assert!(onsets <= 1, "{onsets} onsets");
        let f = a.features();
        assert!(f.energy > 0.9, "{f:?}");
        assert_eq!(f.tempo_bpm, 0.0);
    }

    #[test]
    fn finds_the_tempo() {
        for bpm in [100.0, 120.0, 140.0] {
            let a = SoundAnalyser::new();
            a.push(clicks(bpm, 10.0), RATE);
            let f = a.features();
            assert!(
                (f.tempo_bpm / bpm - 1.0).abs() < 0.02,
                "{bpm}: heard {}",
                f.tempo_bpm
            );
            assert!(f.pulse_hz <= MAX_PULSE_HZ * 1.05);
        }
    }

    #[test]
    fn fast_beats_pulse_at_most_twice_a_second() {
        let a = SoundAnalyser::new();
        a.push(clicks(150.0, 10.0), RATE);
        let f = a.features();
        assert!((f.tempo_bpm - 150.0).abs() < 3.0, "{f:?}");
        // 2.5 beats a second shows as every second beat.
        assert!((f.pulse_hz - f.tempo_bpm / 120.0).abs() < 1e-9, "{f:?}");
    }

    #[test]
    fn the_beat_phase_locks_to_the_clicks() {
        let a = SoundAnalyser::new();
        let samples = clicks(120.0, 12.0);
        let (warm_up, rest) = samples.split_at(RATE as usize * 8);
        a.push(warm_up.to_vec(), RATE);
        assert!(a.features().tempo_bpm > 0.0);
        // At each later onset, the pulse is near its start.
        let mut checked = 0;
        let mut was = 0.0;
        for part in rest.chunks(256) {
            a.push(part.to_vec(), RATE);
            let f = a.features();
            if f.onset == 1.0 && was != 1.0 {
                // At 120 BPM the pulse is the beat itself.
                let off = f.pulse_phase - f.pulse_phase.round();
                assert!(off.abs() < 0.12, "phase {} at an onset", f.pulse_phase);
                checked += 1;
            }
            was = f.onset;
        }
        assert!(checked >= 7, "{checked}");
    }

    #[test]
    fn noise_has_no_tempo() {
        let a = SoundAnalyser::new();
        let mut seed = 7u64;
        let noise: Vec<f32> = (0..RATE as usize * 10)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                ((seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.4
            })
            .collect();
        a.push(noise, RATE);
        assert_eq!(a.features().tempo_bpm, 0.0);
    }

    #[test]
    fn low_and_high_tones_land_in_their_bands() {
        let a = SoundAnalyser::new();
        // A quiet high tone first sets the treble's peak; then a bass note.
        let mut both = tone(6_000.0, 1.0, 0.3);
        let low = tone(80.0, 2.0, 0.5);
        for (b, l) in both.iter_mut().zip(&low) {
            *b += *l;
        }
        both.extend(low.iter().skip(RATE as usize));
        a.push(both, RATE);
        let f = a.features();
        assert!(f.bass > 0.8 && f.treble < 0.3, "{f:?}");

        let a = SoundAnalyser::new();
        a.push(tone(6_000.0, 2.0, 0.3), RATE);
        let f = a.features();
        assert!(f.treble > f.bass && f.bass < 0.3, "{f:?}");
    }

    #[test]
    fn a_quiet_passage_reads_quieter() {
        let a = SoundAnalyser::new();
        a.push(tone(220.0, 2.0, 0.5), RATE);
        let loud = a.features();
        a.push(tone(220.0, 1.0, 0.05), RATE);
        let quiet = a.features();
        assert!(loud.energy > 0.9);
        assert!(quiet.energy < 0.5, "{quiet:?}");
        assert!(quiet.loudness < loud.loudness);
    }

    #[test]
    fn the_same_sound_gives_the_same_features_however_it_is_pushed() {
        let samples = clicks(120.0, 6.0);
        let whole = SoundAnalyser::new();
        whole.push(samples.clone(), RATE);
        let pieces = SoundAnalyser::new();
        for part in samples.chunks(333) {
            pieces.push(part.to_vec(), RATE);
        }
        assert_eq!(whole.features(), pieces.features());
    }

    #[test]
    fn a_new_rate_or_a_reset_starts_afresh() {
        let a = SoundAnalyser::new();
        a.push(clicks(120.0, 6.0), RATE);
        assert!(a.features().seconds > 5.0);
        a.push(vec![0.0; 1024], 44_100);
        assert!(a.features().seconds < 0.1);
        let heard = a.features().onsets;
        a.reset();
        // Everything is forgotten but the count of onsets.
        assert_eq!(
            a.features(),
            SoundFeatures {
                onsets: heard,
                ..SoundFeatures::quiet()
            }
        );
        // Nonsense in, sense out.
        a.push([f32::NAN, f32::INFINITY, 2.0, -9.0].repeat(4096), RATE);
        let f = a.features();
        assert!(f.bands.iter().all(|b| (0.0..=1.0).contains(b)), "{f:?}");
        a.push(vec![0.1; 10], 0);
    }
}
