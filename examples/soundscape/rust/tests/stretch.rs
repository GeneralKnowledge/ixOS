//! Stretch (`src/stretch.rs`): what a stretched song sounds like, measured.

use std::f64::consts::PI;

use soundscape_core::stretch::{StretchMethod, StretchSettings, StretchState, Stretcher};

const RATE: u32 = 44_100;

fn settings(factor: f64, method: StretchMethod) -> StretchSettings {
    StretchSettings {
        factor,
        window_seconds: 0.4,
        method,
        loop_at_end: false,
    }
}

/// `seconds` of a sine at `hz`, interleaved over `channels`.
fn tone(hz: f64, seconds: f64, channels: usize, level: f32) -> Vec<f32> {
    let frames = (seconds * RATE as f64) as usize;
    (0..frames)
        .flat_map(|i| {
            let s = level * (2.0 * PI * hz * i as f64 / RATE as f64).sin() as f32;
            std::iter::repeat_n(s, channels)
        })
        .collect()
}

/// Every block until the end (or `limit` frames), one channel picked out.
fn render(stretcher: &Stretcher, channels: usize, limit: usize) -> Vec<Vec<f32>> {
    let mut out = vec![Vec::new(); channels];
    loop {
        let block = stretcher.next_block();
        match block.state {
            StretchState::Playing => {
                for frame in block.samples.chunks(channels) {
                    for (c, s) in frame.iter().enumerate() {
                        out[c].push(*s);
                    }
                }
            }
            StretchState::Ended => return out,
            StretchState::Waiting => panic!("waiting with the whole song in"),
        }
        if out[0].len() >= limit {
            return out;
        }
    }
}

fn rms(samples: &[f32]) -> f64 {
    (samples.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / samples.len().max(1) as f64).sqrt()
}

/// How strong `hz` is in `samples` (a single-bin DFT).
fn strength(samples: &[f32], hz: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (i, s) in samples.iter().enumerate() {
        let angle = 2.0 * PI * hz * i as f64 / RATE as f64;
        re += *s as f64 * angle.cos();
        im += *s as f64 * angle.sin();
    }
    re.hypot(im) / samples.len() as f64
}

#[test]
fn a_tone_keeps_its_pitch_and_loudness() {
    for method in [StretchMethod::Bands, StretchMethod::Single] {
        let stretcher = Stretcher::seeded(RATE, 1, settings(20.0, method), 1);
        stretcher.append(tone(440.0, 2.0, 1, 0.5));
        stretcher.finish_input();
        let out = render(&stretcher, 1, RATE as usize * 10);
        // Past the fade-in, the middle of the stretch.
        let middle = &out[0][RATE as usize * 2..RATE as usize * 8];
        let level = rms(middle);
        assert!(
            (0.28..0.42).contains(&level),
            "{method:?}: loudness {level} (the tone's is 0.35)"
        );
        let at_pitch = strength(middle, 440.0);
        let off_pitch = strength(middle, 660.0).max(strength(middle, 220.0));
        assert!(
            at_pitch > 20.0 * off_pitch,
            "{method:?}: 440 Hz {at_pitch}, elsewhere {off_pitch}"
        );
    }
}

#[test]
fn a_song_lasts_factor_times_longer() {
    let stretcher = Stretcher::seeded(RATE, 2, settings(8.0, StretchMethod::Bands), 2);
    stretcher.append(tone(220.0, 1.0, 2, 0.3));
    stretcher.finish_input();
    let out = render(&stretcher, 2, usize::MAX);
    let seconds = out[0].len() as f64 / RATE as f64;
    // Eight seconds, plus the last windows fading out.
    assert!((8.0..9.5).contains(&seconds), "lasted {seconds} s");
    assert_eq!(stretcher.next_block().state, StretchState::Ended);
}

#[test]
fn silence_stays_silent() {
    let stretcher = Stretcher::seeded(RATE, 2, settings(50.0, StretchMethod::Bands), 3);
    stretcher.append(vec![0.0; RATE as usize * 2]);
    stretcher.finish_input();
    let out = render(&stretcher, 2, RATE as usize * 5);
    assert!(out.iter().flatten().all(|s| *s == 0.0));
}

#[test]
fn channels_stay_apart() {
    // A tone on the left only: the right stays silent.
    let left_only: Vec<f32> = tone(330.0, 1.0, 1, 0.5)
        .into_iter()
        .flat_map(|s| [s, 0.0])
        .collect();
    let stretcher = Stretcher::seeded(RATE, 2, settings(4.0, StretchMethod::Bands), 4);
    stretcher.append(left_only);
    stretcher.finish_input();
    let out = render(&stretcher, 2, usize::MAX);
    assert!(rms(&out[0]) > 0.1);
    assert!(rms(&out[1]) < 1e-4, "right {}", rms(&out[1]));
}

#[test]
fn opposite_channels_stay_opposite() {
    // The right channel the left turned upside down (all "side", no
    // middle): it must not collapse into the middle.
    let side: Vec<f32> = tone(330.0, 1.0, 1, 0.5)
        .into_iter()
        .flat_map(|s| [s, -s])
        .collect();
    let stretcher = Stretcher::seeded(RATE, 2, settings(4.0, StretchMethod::Bands), 10);
    stretcher.append(side);
    stretcher.finish_input();
    let out = render(&stretcher, 2, usize::MAX);
    let together: f64 = out[0]
        .iter()
        .zip(&out[1])
        .map(|(l, r)| (*l as f64) * (*r as f64))
        .sum::<f64>()
        / out[0].len() as f64;
    assert!(rms(&out[0]) > 0.1);
    assert!(together < -0.9 * rms(&out[0]).powi(2), "{together}");
}

#[test]
fn turning_loop_on_after_the_last_block_starts_again() {
    let stretcher = Stretcher::seeded(RATE, 1, settings(1.0, StretchMethod::Single), 11);
    stretcher.append(tone(440.0, 0.5, 1, 0.5));
    stretcher.finish_input();
    // A twin with the same seed runs one block ahead, so the real one
    // stops on its last Playing block without asking for the Ended one:
    // Loop is turned on while the stretch hasn't ended yet. Same seed,
    // same sound.
    let twin = Stretcher::seeded(RATE, 1, settings(1.0, StretchMethod::Single), 11);
    twin.append(tone(440.0, 0.5, 1, 0.5));
    twin.finish_input();
    let mut playing = 0;
    loop {
        let ahead = twin.next_block();
        if ahead.state != StretchState::Playing {
            break;
        }
        let block = stretcher.next_block();
        assert_eq!(block.state, StretchState::Playing);
        assert_eq!(block.samples, ahead.samples);
        playing += 1;
        assert!(playing < 40);
    }
    let mut looping = stretcher.settings();
    looping.loop_at_end = true;
    stretcher.set_settings(looping);
    assert_eq!(stretcher.next_block().state, StretchState::Playing);
}

#[test]
fn a_new_texture_carries_on_from_what_was_heard() {
    // A 1.5 s window lays 16,384 frames a step, so half a step is still
    // queued after the first block when the texture changes.
    let stretcher = Stretcher::seeded(RATE, 1, settings(2.0, StretchMethod::Single), 12);
    let mut first_settings = stretcher.settings();
    first_settings.window_seconds = 1.5;
    stretcher.set_settings(first_settings);
    stretcher.append(tone(440.0, 4.0, 1, 0.5));
    stretcher.finish_input();
    let first = stretcher.next_block();
    let mut changed = stretcher.settings();
    changed.window_seconds = 3.0;
    stretcher.set_settings(changed);
    let next = stretcher.next_block();
    // One block of 8,192 frames at 2× is 4,096 frames of song.
    let heard = 8192.0 / 2.0 / RATE as f64;
    assert!(
        (first.song_seconds - heard).abs() < 0.05,
        "{}",
        first.song_seconds
    );
    // The second block carries on from there: two blocks heard. Starting
    // the new texture where the old one's next window was would put it
    // about 0.09 s further on.
    assert!(
        (next.song_seconds - 2.0 * heard).abs() < 0.05,
        "{}",
        next.song_seconds
    );
}

#[test]
fn band_levels_follow_where_the_sound_is() {
    // A low tone lights the low bands, a high one the high bands.
    let level = |hz: f64| {
        let stretcher = Stretcher::seeded(RATE, 1, settings(4.0, StretchMethod::Bands), 13);
        stretcher.append(tone(hz, 2.0, 1, 0.5));
        stretcher.finish_input();
        let mut last = Vec::new();
        for _ in 0..10 {
            last = stretcher.next_block().band_levels;
        }
        last
    };
    let low = level(100.0);
    let high = level(8000.0);
    assert_eq!(low.len(), stretcher_bands());
    let loudest = |levels: &[f32]| {
        (0..levels.len())
            .max_by(|&a, &b| levels[a].total_cmp(&levels[b]))
            .unwrap()
    };
    assert!(loudest(&low) < loudest(&high), "{low:?} {high:?}");
}

fn stretcher_bands() -> usize {
    Stretcher::seeded(RATE, 1, settings(4.0, StretchMethod::Bands), 0).band_count() as usize
}

#[test]
fn never_clips() {
    // A full-scale square wave piles up far louder than 1 once its
    // phases are scattered; the limiter keeps it under.
    let square: Vec<f32> = (0..RATE as usize)
        .map(|i| if (i / 50) % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    let stretcher = Stretcher::seeded(RATE, 1, settings(4.0, StretchMethod::Single), 5);
    stretcher.append(square);
    stretcher.finish_input();
    let out = render(&stretcher, 1, usize::MAX);
    assert!(out[0].iter().all(|s| s.abs() <= 1.0));
}

#[test]
fn waits_for_the_song_to_arrive() {
    let stretcher = Stretcher::seeded(RATE, 1, settings(1000.0, StretchMethod::Bands), 6);
    assert_eq!(stretcher.next_block().state, StretchState::Waiting);
    // Enough for the longest window: playing starts before the rest.
    stretcher.append(tone(440.0, 0.5, 1, 0.5));
    assert_eq!(stretcher.next_block().state, StretchState::Playing);
    assert!(!stretcher.has_whole_song());
}

#[test]
fn looping_goes_on_past_the_end() {
    let mut looping = settings(1.0, StretchMethod::Bands);
    looping.loop_at_end = true;
    let stretcher = Stretcher::seeded(RATE, 1, looping, 7);
    stretcher.append(tone(440.0, 0.5, 1, 0.5));
    stretcher.finish_input();
    // Ten times the song's length and still playing.
    for _ in 0..30 {
        let block = stretcher.next_block();
        assert_eq!(block.state, StretchState::Playing);
        assert!(block.song_seconds <= 0.5);
    }
}

#[test]
fn seek_and_settings_while_playing() {
    let stretcher = Stretcher::seeded(RATE, 2, settings(100.0, StretchMethod::Bands), 8);
    stretcher.append(tone(440.0, 3.0, 2, 0.5));
    stretcher.finish_input();
    stretcher.next_block();
    stretcher.seek(2.0);
    let block = stretcher.next_block();
    assert!(
        (block.song_seconds - 2.0).abs() < 0.05,
        "{}",
        block.song_seconds
    );

    let mut slower = stretcher.settings();
    slower.factor = 50_000.0;
    slower.method = StretchMethod::Single;
    stretcher.set_settings(slower);
    assert_eq!(stretcher.settings().factor, 10_000.0);
    assert_eq!(stretcher.band_count(), 1);
    let block = stretcher.next_block();
    assert_eq!(block.state, StretchState::Playing);
    assert!((block.song_seconds - 2.0).abs() < 0.05);
}

#[test]
fn renders_quickly() {
    // The phone has to keep up with nine bands of stereo at 1000×. The
    // app's Rust is optimised (several times faster); this unoptimised
    // test build only has to stay within a few times real time, so a slow
    // CI machine doesn't fail it.
    let stretcher = Stretcher::seeded(RATE, 2, settings(1000.0, StretchMethod::Bands), 9);
    stretcher.append(tone(440.0, 2.0, 2, 0.5));
    stretcher.finish_input();
    let started = std::time::Instant::now();
    let out = render(&stretcher, 2, RATE as usize * 5);
    let took = started.elapsed().as_secs_f64();
    let made = out[0].len() as f64 / RATE as f64;
    eprintln!("rendered {made:.1} s of sound in {took:.2} s");
    assert!(took < made * 4.0, "{took} s to render {made} s");
}

#[test]
fn a_new_factor_keeps_the_place_in_the_song() {
    // Sound queued at 2× still counts at 2× after a change to 8×.
    let stretcher = Stretcher::seeded(RATE, 1, settings(2.0, StretchMethod::Single), 13);
    let mut start = stretcher.settings();
    start.window_seconds = 6.0;
    stretcher.set_settings(start);
    stretcher.append(tone(440.0, 8.0, 1, 0.5));
    stretcher.finish_input();
    stretcher.next_block();
    let mut faster = stretcher.settings();
    faster.factor = 8.0;
    stretcher.set_settings(faster);
    let second = stretcher.next_block();
    // Both blocks came from the queue rendered at 2×.
    let heard = 2.0 * 8192.0 / 2.0 / RATE as f64;
    assert!(
        (second.song_seconds - heard).abs() < 0.05,
        "{}",
        second.song_seconds
    );
}
