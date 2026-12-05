//! Stretch: a song slowed down by up to ten thousand times into an ambient
//! wash of sound, with its pitch kept (`docs/stretch.md`).
//!
//! Two published techniques, both written here from their published
//! descriptions without reading or copying anyone's code:
//!
//! - **PaulStretch** (Nasca Octavian Paul, who released the algorithm into
//!   the public domain). Take a window of the song, find its spectrum, keep
//!   how loud each frequency is but give each a random phase, turn it back
//!   into sound and lay the windows over each other. Move through the song
//!   by the output step divided by the stretch factor. The random phases
//!   turn a held note into a smooth, endless tone: each window keeps the
//!   song's colour but none of its timing.
//! - **NessStretch** (Alex Ness, Jem Altieri and Sam Pluta), the default.
//!   One window size blurs everything equally; NessStretch splits the sound
//!   into frequency bands and gives the highest bands the shortest windows
//!   (each band's window is half the one below it), so cymbals, breath and
//!   consonants stay crisp while the bass still glides. Their published
//!   layout at 44.1 kHz is nine bands, from 65,536 samples below 86 Hz down
//!   to 256 samples above 11 kHz; [`StretchMethod::Bands`] follows it,
//!   with the longest window set by the texture.
//!
//! Each window is shaped with a Hann window before and after, and windows
//! are laid a quarter of a window apart, which sums to a constant.
//!
//! A stretched song is far too long to render ahead (a three-minute song
//! at 1000× lasts fifty hours), so a [`Stretcher`] renders it a block at a
//! time while it plays. The app decodes the song, hands its samples over
//! with [`Stretcher::append`] (playing can start before the whole song has
//! arrived) and asks for the next block whenever the audio engine has room.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::Mutex;

/// The slowest stretch: one second of song lasts close to three hours.
pub const MAX_FACTOR: f64 = 10_000.0;
/// No stretch: the song at its own length, smeared by the random phases.
pub const MIN_FACTOR: f64 = 1.0;
/// The shortest longest-window, in seconds.
pub const MIN_WINDOW_SECONDS: f64 = 0.05;
/// The longest window, in seconds: everything blurs into one tone.
pub const MAX_WINDOW_SECONDS: f64 = 6.0;
/// What the window starts at: NessStretch's 65,536 samples at 44.1 kHz.
pub const DEFAULT_WINDOW_SECONDS: f64 = 1.5;
/// The most bands [`StretchMethod::Bands`] uses.
const MAX_BANDS: usize = 9;
/// The shortest window any band uses, as a power of two (256 samples).
const MIN_WINDOW_EXPONENT: u32 = 8;
/// Frames in each block handed to the app (about a fifth of a second).
const BLOCK_FRAMES: usize = 8192;
/// The loudest a sample may be; louder blocks are turned down smoothly.
const CEILING: f32 = 0.98;
/// How fast the gain recovers after a loud block, per block.
const RECOVERY: f32 = 1.02;

/// How the song is taken apart.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StretchMethod {
    /// NessStretch: frequency bands, the higher the shorter their window,
    /// so the top stays crisp.
    Bands,
    /// PaulStretch: one window for every frequency; softer and blurrier.
    Single,
}

/// How a song is stretched. Changing these while it plays is allowed
/// ([`Stretcher::set_settings`]).
#[derive(uniffi::Record, Clone, Copy, Debug, PartialEq)]
pub struct StretchSettings {
    /// How many times longer the song lasts: 1 to 10,000.
    pub factor: f64,
    /// The longest window, in seconds (the lowest band's, with `Bands`):
    /// short keeps more of the song's detail, long blurs it into one tone.
    pub window_seconds: f64,
    pub method: StretchMethod,
    /// Start again from the beginning at the end of the song, for ever.
    pub loop_at_end: bool,
}

impl Default for StretchSettings {
    fn default() -> Self {
        Self {
            factor: 8.0,
            window_seconds: DEFAULT_WINDOW_SECONDS,
            method: StretchMethod::Bands,
            loop_at_end: false,
        }
    }
}

impl StretchSettings {
    /// The same settings with every value inside its allowed range.
    pub fn clamped(self) -> Self {
        let factor = if self.factor.is_finite() {
            self.factor.clamp(MIN_FACTOR, MAX_FACTOR)
        } else {
            MIN_FACTOR
        };
        let window_seconds = if self.window_seconds.is_finite() {
            self.window_seconds
                .clamp(MIN_WINDOW_SECONDS, MAX_WINDOW_SECONDS)
        } else {
            DEFAULT_WINDOW_SECONDS
        };
        Self {
            factor,
            window_seconds,
            ..self
        }
    }
}

/// The settings the Stretch screen opens with.
#[uniffi::export]
pub fn default_stretch_settings() -> StretchSettings {
    StretchSettings::default()
}

/// A stretch the app offers: a name and its factor.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct StretchChoice {
    /// "1,000×".
    pub label: String,
    pub factor: f64,
}

/// The stretches the app offers, slowest last.
#[uniffi::export]
pub fn stretch_factors() -> Vec<StretchChoice> {
    [
        2.0, 4.0, 8.0, 20.0, 50.0, 100.0, 300.0, 1000.0, 3000.0, 10_000.0,
    ]
    .into_iter()
    .map(|factor| StretchChoice {
        label: format!("{}×", group_thousands(factor as u64)),
        factor,
    })
    .collect()
}

/// A texture the app offers: what it calls it and its longest window.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct StretchTexture {
    /// "Detailed", "Classic", "Dreamy", "Endless".
    pub label: String,
    pub window_seconds: f64,
}

/// The textures the app offers, most detailed first.
#[uniffi::export]
pub fn stretch_textures() -> Vec<StretchTexture> {
    [
        ("Detailed", 0.4),
        ("Classic", DEFAULT_WINDOW_SECONDS),
        ("Dreamy", 3.0),
        ("Endless", MAX_WINDOW_SECONDS),
    ]
    .into_iter()
    .map(|(label, window_seconds)| StretchTexture {
        label: label.to_string(),
        window_seconds,
    })
    .collect()
}

/// How long a song of `song_seconds` lasts stretched `factor` times, in
/// words: "30 s", "6 min", "2 h 38 min", "21 days".
#[uniffi::export]
pub fn stretched_length(song_seconds: f64, factor: f64) -> String {
    let seconds = (song_seconds.max(0.0) * factor.max(0.0)).round();
    if !seconds.is_finite() {
        return "for ever".to_string();
    }
    let minutes = (seconds / 60.0).round() as u64;
    if seconds < 60.0 {
        format!("{} s", seconds as u64)
    } else if minutes < 60 {
        format!("{minutes} min")
    } else if minutes < 72 * 60 {
        let (h, m) = (minutes / 60, minutes % 60);
        if m == 0 {
            format!("{h} h")
        } else {
            format!("{h} h {m} min")
        }
    } else {
        format!(
            "{} days",
            group_thousands((minutes as f64 / 1440.0).round() as u64)
        )
    }
}

fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What a call to [`Stretcher::next_block`] found.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StretchState {
    /// The block holds sound.
    Playing,
    /// The song hasn't arrived far enough yet; the block is empty. Ask
    /// again once more has been appended.
    Waiting,
    /// The song has been played through (and isn't looping); the block
    /// is empty and every later one will be.
    Ended,
}

/// One block of stretched sound.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct StretchBlock {
    pub state: StretchState,
    /// Interleaved samples, channel by channel (left, right, left, ...),
    /// between -1 and 1. Empty unless `state` is `Playing`.
    pub samples: Vec<f32>,
    /// Where in the original song the stretch is, in seconds.
    pub song_seconds: f64,
    /// How loud each frequency band is in this block, lowest first (one
    /// entry for PaulStretch), as root-mean-square level, for visuals to
    /// follow. Empty unless `state` is `Playing`.
    pub band_levels: Vec<f32>,
}

/// Renders one song stretched, a block at a time. Thread-safe: the app
/// appends from the decoder and takes blocks from the audio engine.
#[derive(uniffi::Object)]
pub struct Stretcher {
    engine: Mutex<Engine>,
}

#[uniffi::export]
impl Stretcher {
    /// A stretcher for a song of `channels` channels at `sample_rate`
    /// samples a second. Its samples follow with `append`.
    #[uniffi::constructor]
    pub fn new(sample_rate: u32, channels: u32, settings: StretchSettings) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5eed);
        Self::seeded(sample_rate, channels, settings, seed)
    }

    /// More of the song: interleaved samples, a whole number of frames.
    pub fn append(&self, samples: Vec<f32>) {
        self.lock().append(&samples);
    }

    /// The whole song has been appended.
    pub fn finish_input(&self) {
        self.lock().input_finished = true;
    }

    /// The next block of sound (8,192 frames).
    pub fn next_block(&self) -> StretchBlock {
        self.lock().next_block()
    }

    /// Changes the stretch while it plays. A new window or method starts
    /// its windows afresh, so the sound dips for a moment.
    pub fn set_settings(&self, settings: StretchSettings) {
        self.lock().set_settings(settings);
    }

    pub fn settings(&self) -> StretchSettings {
        self.lock().settings
    }

    /// Moves to `song_seconds` into the original song: the next block is
    /// from there, with the windows still being laid fading out under it.
    pub fn seek(&self, song_seconds: f64) {
        self.lock().seek(song_seconds);
    }

    /// How long the original song is, in seconds, as far as it has
    /// arrived.
    pub fn song_seconds(&self) -> f64 {
        let engine = self.lock();
        engine.input_frames() as f64 / engine.sample_rate as f64
    }

    /// Whether the whole song has arrived.
    pub fn has_whole_song(&self) -> bool {
        self.lock().input_finished
    }

    /// How many frequency bands the stretch uses now.
    pub fn band_count(&self) -> u32 {
        self.lock().bands.len() as u32
    }
}

impl Stretcher {
    /// The same with a fixed random seed, so tests repeat.
    pub fn seeded(sample_rate: u32, channels: u32, settings: StretchSettings, seed: u64) -> Self {
        Self {
            engine: Mutex::new(Engine::new(sample_rate, channels, settings, seed)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Engine> {
        // A panic while rendering leaves nothing half-written that matters.
        self.engine.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Engine {
    sample_rate: u32,
    channels: usize,
    settings: StretchSettings,
    /// The song so far, one vector per channel.
    input: Vec<Vec<f32>>,
    input_finished: bool,
    /// Lowest first.
    bands: Vec<Band>,
    ended: bool,
    gain: f32,
    rng: SplitMix,
}

/// One frequency band, stretched with its own window.
struct Band {
    /// Window length in frames, a power of two.
    size: usize,
    /// A quarter of `size`: how far apart windows are laid in the output.
    hop: usize,
    /// The spectrum bins this band keeps: `low..high`, out of `size / 2 + 1`.
    low: usize,
    high: usize,
    window: Vec<f64>,
    fft: Fft,
    /// Where the next window starts in the song, in frames.
    position: f64,
    /// The sound being laid together, one vector of `size` per channel.
    pending: Vec<Vec<f64>>,
    /// Finished sound waiting to be handed out, one queue per channel.
    ready: Vec<VecDeque<f64>>,
    /// How far through the song the sound in `ready` reaches, in frames:
    /// each hop counts at the factor that rendered it, so a new factor
    /// doesn't change where the queued sound came from.
    ready_source: f64,
    /// Steps taken since the band passed the end of the song.
    tail: usize,
}

impl Band {
    fn new(size: usize, low_hz: f64, high_hz: f64, sample_rate: u32, channels: usize) -> Self {
        let half = size / 2;
        let bin = |hz: f64| ((hz * size as f64 / sample_rate as f64).ceil() as usize).min(half + 1);
        Self {
            size,
            hop: size / 4,
            low: bin(low_hz),
            high: if high_hz >= sample_rate as f64 / 2.0 {
                half + 1
            } else {
                bin(high_hz)
            },
            window: hann(size),
            fft: Fft::new(size),
            position: 0.0,
            pending: vec![vec![0.0; size]; channels],
            ready: vec![VecDeque::new(); channels],
            ready_source: 0.0,
            tail: 0,
        }
    }

    /// Whether this band has let its last window fade out.
    fn done(&self) -> bool {
        self.tail >= 4
    }
}

/// The bands for `settings`: one for PaulStretch, up to nine for
/// NessStretch, each half the window of the one below and covering the
/// octave above it.
fn make_bands(settings: &StretchSettings, sample_rate: u32, channels: usize) -> Vec<Band> {
    let longest = window_frames(settings.window_seconds, sample_rate);
    let nyquist = sample_rate as f64 / 2.0;
    let count = match settings.method {
        StretchMethod::Single => 1,
        StretchMethod::Bands => {
            ((longest.trailing_zeros() - MIN_WINDOW_EXPONENT + 1) as usize).clamp(1, MAX_BANDS)
        }
    };
    (0..count)
        .map(|i| {
            let high = nyquist / f64::powi(2.0, (count - 1 - i) as i32);
            let low = if i == 0 { 0.0 } else { high / 2.0 };
            Band::new(longest >> i, low, high, sample_rate, channels)
        })
        .collect()
}

impl Engine {
    fn new(sample_rate: u32, channels: u32, settings: StretchSettings, seed: u64) -> Self {
        let sample_rate = sample_rate.max(1);
        let channels = channels.clamp(1, 8) as usize;
        let settings = settings.clamped();
        Self {
            sample_rate,
            channels,
            settings,
            input: vec![Vec::new(); channels],
            input_finished: false,
            bands: make_bands(&settings, sample_rate, channels),
            ended: false,
            gain: 1.0,
            rng: SplitMix(seed),
        }
    }

    fn input_frames(&self) -> usize {
        self.input[0].len()
    }

    fn append(&mut self, samples: &[f32]) {
        if self.input_finished {
            return;
        }
        for frame in samples.chunks_exact(self.channels) {
            for (channel, &sample) in self.input.iter_mut().zip(frame) {
                channel.push(if sample.is_finite() { sample } else { 0.0 });
            }
        }
    }

    fn set_settings(&mut self, settings: StretchSettings) {
        let settings = settings.clamped();
        let old = self.settings;
        self.settings = settings;
        if window_frames(settings.window_seconds, self.sample_rate)
            != window_frames(old.window_seconds, self.sample_rate)
            || settings.method != old.method
        {
            // Carry on from the sound already handed out, not from the
            // next window: what was rendered but not handed out is dropped
            // with the old bands.
            let at = self.delivered_position();
            self.bands = make_bands(&settings, self.sample_rate, self.channels);
            for band in &mut self.bands {
                band.position = at;
            }
        }
        // Loop turned on once the song has been played through (or its
        // last windows rendered): start again from the top.
        let finished = self.ended || self.bands.iter().all(Band::done);
        if settings.loop_at_end && !old.loop_at_end && finished {
            self.seek(0.0);
        }
    }

    /// Where in the song the sound handed out so far has reached, in
    /// frames: the lowest band's next window, less what it has rendered
    /// and not handed out.
    fn delivered_position(&self) -> f64 {
        let band = &self.bands[0];
        (band.position - band.ready_source).max(0.0)
    }

    fn seek(&mut self, song_seconds: f64) {
        let frame = (song_seconds.max(0.0) * self.sample_rate as f64).floor();
        let last = self.input_frames().saturating_sub(1) as f64;
        for band in &mut self.bands {
            band.position = frame.min(last.max(0.0));
            band.tail = 0;
            band.ready_source = 0.0;
            // Sound rendered from the old place is dropped, so the next
            // block is from the new one; the windows still being laid
            // fade out under it.
            for ready in &mut band.ready {
                ready.clear();
            }
        }
        self.ended = false;
    }

    fn song_seconds(&self) -> f64 {
        let end = self.input_frames() as f64;
        let at = self.delivered_position();
        at.min(end) / self.sample_rate as f64
    }

    fn empty(&self, state: StretchState) -> StretchBlock {
        StretchBlock {
            state,
            samples: Vec::new(),
            song_seconds: self.song_seconds(),
            band_levels: Vec::new(),
        }
    }

    fn next_block(&mut self) -> StretchBlock {
        if self.ended {
            return self.empty(StretchState::Ended);
        }
        if self.input_finished && self.input_frames() == 0 {
            self.ended = true;
            return self.empty(StretchState::Ended);
        }
        for b in 0..self.bands.len() {
            while self.bands[b].ready[0].len() < BLOCK_FRAMES && !self.bands[b].done() {
                if !self.step(b) {
                    return self.empty(StretchState::Waiting);
                }
            }
        }
        let all_done = self.bands.iter().all(Band::done);
        let frames = if all_done {
            let left = self
                .bands
                .iter()
                .map(|b| b.ready[0].len())
                .max()
                .unwrap_or(0);
            if left == 0 {
                self.ended = true;
                return self.empty(StretchState::Ended);
            }
            left.min(BLOCK_FRAMES)
        } else {
            BLOCK_FRAMES
        };
        let channels = self.channels;
        let mut mixed = vec![0.0f64; frames * channels];
        let mut band_levels = Vec::with_capacity(self.bands.len());
        for band in &mut self.bands {
            let mut power = 0.0;
            let queued = band.ready[0].len();
            if queued > 0 {
                band.ready_source -= band.ready_source * frames.min(queued) as f64 / queued as f64;
            }
            for (channel, ready) in band.ready.iter_mut().enumerate() {
                for i in 0..frames {
                    let sample = ready.pop_front().unwrap_or(0.0);
                    power += sample * sample;
                    mixed[i * channels + channel] += sample;
                }
            }
            band_levels.push((power / (frames * channels).max(1) as f64).sqrt() as f32);
        }
        StretchBlock {
            state: StretchState::Playing,
            samples: self.limit(&mixed),
            song_seconds: self.song_seconds(),
            band_levels,
        }
    }

    /// Lays the next window of band `b` and moves its first quarter to
    /// `ready`. False when the song hasn't arrived far enough yet.
    fn step(&mut self, b: usize) -> bool {
        let len = self.input_frames();
        let looping = self.settings.loop_at_end;
        let factor = self.settings.factor;
        let band = &mut self.bands[b];
        if band.position as usize >= len {
            if !self.input_finished {
                return false;
            }
            if looping {
                band.position %= len as f64;
            }
        }
        let start = band.position as usize;
        if !self.input_finished && start + band.size > len {
            return false;
        }
        if start < len {
            band.position += band.hop as f64 / factor;
            band.ready_source += band.hop as f64 / factor;
            let wrap = looping && self.input_finished;
            add_window(band, &self.input, start, wrap, &mut self.rng);
        } else {
            band.tail += 1;
        }
        let hop = band.hop;
        for (pending, ready) in band.pending.iter_mut().zip(band.ready.iter_mut()) {
            ready.extend(&pending[..hop]);
            pending.copy_within(hop.., 0);
            let n = pending.len();
            pending[n - hop..].fill(0.0);
        }
        true
    }

    /// Interleaved samples kept under the ceiling: a block that would clip
    /// is turned down, gliding from the last gain so the change makes no
    /// click; the gain recovers slowly afterwards.
    fn limit(&mut self, mixed: &[f64]) -> Vec<f32> {
        let peak = mixed.iter().fold(0.0f32, |p, s| p.max(s.abs() as f32));
        let from = self.gain;
        let to = if peak * from > CEILING {
            CEILING / peak
        } else {
            (from * RECOVERY).min(1.0)
        };
        let frames = (mixed.len() / self.channels).max(1) as f32;
        let out = mixed
            .chunks(self.channels)
            .enumerate()
            .flat_map(|(i, frame)| {
                let glide = from + (to - from) * (i as f32 + 1.0) / frames;
                // While the gain glides down, a frame louder than the
                // ceiling at the gliding gain is held to the ceiling.
                let loudest = frame.iter().fold(0.0f32, |p, s| p.max(s.abs() as f32));
                let gain = if loudest * glide > CEILING {
                    CEILING / loudest
                } else {
                    glide
                };
                frame.iter().map(move |s| *s as f32 * gain)
            })
            .collect();
        self.gain = to;
        out
    }
}

/// Lays one window of `band`, starting `start` frames into the song, over
/// its pending sound. Channels go through the FFT two at a time (one as the
/// real part, one as the imaginary), and every channel shares the same
/// random phases, so the stereo picture holds.
fn add_window(band: &mut Band, input: &[Vec<f32>], start: usize, wrap: bool, rng: &mut SplitMix) {
    let n = band.size;
    let half = n / 2;
    let len = input[0].len();
    let phases: Vec<(f64, f64)> = (0..=half)
        .map(|k| {
            if k < band.low || k >= band.high {
                (0.0, 0.0)
            } else {
                let angle = rng.unit() * 2.0 * PI;
                (angle.cos(), angle.sin())
            }
        })
        .collect();
    // The inverse FFT needs 1/n. With random phases the windows no longer
    // line up, so they add by power, not amplitude: each sample gets the
    // squared windows of four windows (1.5 in all) times the power of a
    // shaped window spread evenly (Hann² averages 0.375), and
    // √(1.5 × 0.375) = 0.75 keeps the song as loud as it was.
    let scale = 1.0 / (0.75 * n as f64);
    let sample = |channel: &[f32], at: usize| -> f64 {
        if at < len {
            channel[at] as f64
        } else if wrap {
            channel[at % len] as f64
        } else {
            0.0
        }
    };
    let mut re = vec![0.0; n];
    let mut im = vec![0.0; n];
    for pair in (0..input.len()).step_by(2) {
        let left = &input[pair];
        let right = input.get(pair + 1);
        for i in 0..n {
            re[i] = sample(left, start + i) * band.window[i];
            im[i] = right.map_or(0.0, |r| sample(r, start + i)) * band.window[i];
        }
        band.fft.forward(&mut re, &mut im);
        // Untangle the two channels: L = (X[k] + X*[n-k]) / 2,
        // R = (X[k] - X*[n-k]) / 2i, each a complex number.
        let channels: Vec<((f64, f64), (f64, f64))> = (0..=half)
            .map(|k| {
                let m = (n - k) % n;
                let (xr, xi, yr, yi) = (re[k], im[k], re[m], im[m]);
                let l = ((xr + yr) / 2.0, (xi - yi) / 2.0);
                let r = ((xi + yi) / 2.0, (yr - xr) / 2.0);
                (l, r)
            })
            .collect();
        // Both channels turned by the same random phase, which scatters
        // the timing but keeps the difference between left and right (so
        // a sound panned or out of phase stays so), then packed back into
        // one spectrum whose inverse is left + i·right.
        for k in 0..=half {
            let (cos, sin) = phases[k];
            let ((lr, li), (rr, ri)) = channels[k];
            if k < band.low || k >= band.high {
                re[k] = 0.0;
                im[k] = 0.0;
                if k != 0 && k != half {
                    re[n - k] = 0.0;
                    im[n - k] = 0.0;
                }
            } else if k == 0 || k == half {
                // These bins of a real sound are real: a common sign only.
                let sign = if cos < 0.0 { -1.0 } else { 1.0 };
                re[k] = lr * sign;
                im[k] = rr * sign;
            } else {
                let (a, bb) = (lr * cos - li * sin, lr * sin + li * cos);
                let (c, d) = (rr * cos - ri * sin, rr * sin + ri * cos);
                re[k] = a - d;
                im[k] = bb + c;
                re[n - k] = a + d;
                im[n - k] = c - bb;
            }
        }
        band.fft.inverse(&mut re, &mut im);
        for i in 0..n {
            let shape = band.window[i] * scale;
            band.pending[pair][i] += re[i] * shape;
            if right.is_some() {
                band.pending[pair + 1][i] += im[i] * shape;
            }
        }
    }
}

/// The window length in frames for `seconds`: the nearest power of two,
/// at least 256.
fn window_frames(seconds: f64, sample_rate: u32) -> usize {
    let frames = (seconds * sample_rate as f64).max(256.0);
    let exponent = frames.log2().round() as u32;
    1usize << exponent.clamp(MIN_WINDOW_EXPONENT, 19)
}

/// A periodic Hann window, which laid a quarter apart and applied twice
/// sums to a constant.
fn hann(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos())
        .collect()
}

/// A small, fast random number source (SplitMix64). Good enough for phases.
struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// An in-place radix-2 FFT for one power-of-two size, so the app needs no
/// extra dependency for the one transform it does.
pub(crate) struct Fft {
    n: usize,
    cos: Vec<f64>,
    sin: Vec<f64>,
    reversed: Vec<usize>,
}

impl Fft {
    pub(crate) fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2);
        let bits = n.trailing_zeros();
        let reversed = (0..n)
            .map(|i| i.reverse_bits() >> (usize::BITS - bits))
            .collect();
        let cos = (0..n / 2)
            .map(|k| (2.0 * PI * k as f64 / n as f64).cos())
            .collect();
        let sin = (0..n / 2)
            .map(|k| (2.0 * PI * k as f64 / n as f64).sin())
            .collect();
        Self {
            n,
            cos,
            sin,
            reversed,
        }
    }

    pub(crate) fn forward(&self, re: &mut [f64], im: &mut [f64]) {
        self.transform(re, im, -1.0);
    }

    /// The inverse, unscaled (the caller divides by `n`).
    fn inverse(&self, re: &mut [f64], im: &mut [f64]) {
        self.transform(re, im, 1.0);
    }

    fn transform(&self, re: &mut [f64], im: &mut [f64], sign: f64) {
        let n = self.n;
        for i in 0..n {
            let j = self.reversed[i];
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut length = 2;
        while length <= n {
            let half = length / 2;
            let step = n / length;
            for start in (0..n).step_by(length) {
                for k in 0..half {
                    let (wr, wi) = (self.cos[k * step], sign * self.sin[k * step]);
                    let (a, b) = (start + k, start + k + half);
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            length *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_round_trip() {
        let fft = Fft::new(64);
        let signal: Vec<f64> = (0..64).map(|i| ((i * 7 % 13) as f64) - 6.0).collect();
        let mut re = signal.clone();
        let mut im = vec![0.0; 64];
        fft.forward(&mut re, &mut im);
        fft.inverse(&mut re, &mut im);
        for (a, b) in re.iter().zip(&signal) {
            assert!((a / 64.0 - b).abs() < 1e-9);
        }
    }

    #[test]
    fn fft_finds_a_tone() {
        let fft = Fft::new(256);
        let mut re: Vec<f64> = (0..256)
            .map(|i| (2.0 * PI * 10.0 * i as f64 / 256.0).sin())
            .collect();
        let mut im = vec![0.0; 256];
        fft.forward(&mut re, &mut im);
        let loudest = (0..128)
            .max_by(|&a, &b| re[a].hypot(im[a]).total_cmp(&re[b].hypot(im[b])))
            .unwrap();
        assert_eq!(loudest, 10);
    }

    #[test]
    fn window_sizes_are_powers_of_two() {
        assert_eq!(window_frames(0.5, 44_100), 16_384);
        assert_eq!(window_frames(1.5, 44_100), 65_536);
        assert_eq!(window_frames(0.0, 44_100), 256);
        assert_eq!(window_frames(100.0, 48_000), 1 << 19);
    }

    #[test]
    fn hann_squared_quarter_overlap_is_flat() {
        let n = 1024;
        let w = hann(n);
        for i in 0..n / 4 {
            let sum: f64 = (0..4).map(|k| w[i + k * n / 4].powi(2)).sum();
            assert!((sum - 1.5).abs() < 1e-9, "{sum}");
        }
    }

    #[test]
    fn default_bands_follow_nessstretch() {
        let bands = make_bands(&StretchSettings::default(), 44_100, 2);
        let sizes: Vec<usize> = bands.iter().map(|b| b.size).collect();
        assert_eq!(
            sizes,
            [65536, 32768, 16384, 8192, 4096, 2048, 1024, 512, 256]
        );
        // About 86 Hz, 172 Hz, ... 11,025 Hz between bands, and between
        // them they cover every bin once.
        let edge = |b: &Band| b.high as f64 * 44_100.0 / b.size as f64;
        assert!((edge(&bands[0]) - 86.1).abs() < 1.0);
        assert!((edge(&bands[7]) - 11_025.0).abs() < 1.0);
        assert_eq!(bands[0].low, 0);
        assert_eq!(bands[8].high, 129);
        for pair in bands.windows(2) {
            let top = pair[0].high as f64 / pair[0].size as f64;
            let bottom = pair[1].low as f64 / pair[1].size as f64;
            assert!((top - bottom).abs() < 1.0 / pair[1].size as f64 + 1e-12);
        }
    }

    #[test]
    fn single_is_one_band() {
        let settings = StretchSettings {
            method: StretchMethod::Single,
            window_seconds: 0.25,
            ..Default::default()
        };
        let bands = make_bands(&settings, 44_100, 1);
        assert_eq!(bands.len(), 1);
        assert_eq!((bands[0].low, bands[0].high), (0, bands[0].size / 2 + 1));
    }

    #[test]
    fn lengths_read_naturally() {
        assert_eq!(stretched_length(3.0, 10.0), "30 s");
        assert_eq!(stretched_length(180.0, 2.0), "6 min");
        assert_eq!(stretched_length(180.0, 100.0), "5 h");
        assert_eq!(stretched_length(190.0, 50.0), "2 h 38 min");
        assert_eq!(stretched_length(180.0, 1000.0), "50 h");
        assert_eq!(stretched_length(180.0, 10_000.0), "21 days");
    }

    #[test]
    fn choices_run_to_ten_thousand() {
        let factors = stretch_factors();
        assert_eq!(factors.last().unwrap().label, "10,000×");
        assert!(factors.iter().any(|c| c.label == "1,000×"));
        assert_eq!(stretch_textures()[1].window_seconds, DEFAULT_WINDOW_SECONDS);
    }
}
