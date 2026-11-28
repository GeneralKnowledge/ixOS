//! Stretches a WAV file on the computer with the same engine the app uses,
//! to hear a setting before the phone:
//!
//! ```text
//! cargo run --release --example stretch_wav -- song.wav out.wav 1000 [minutes] [single] [window-seconds]
//! ```
//!
//! Reads 16- or 24-bit PCM or 32-bit float WAV; writes 16-bit PCM. A big
//! stretch lasts days, so only the first `minutes` (default 10) are
//! written. `single` uses PaulStretch's one window instead of NessStretch's
//! bands. Convert other formats first, e.g. `ffmpeg -i song.mp3 song.wav`.

use std::io::Write;

use soundscape_core::stretch::{StretchMethod, StretchSettings, StretchState, Stretcher};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!(
            "usage: stretch_wav <in.wav> <out.wav> <factor> [minutes] [single] [window-seconds]"
        );
        std::process::exit(2);
    }
    let factor: f64 = args[3].parse().expect("factor is a number");
    let minutes: f64 = args
        .get(4)
        .map_or(10.0, |m| m.parse().expect("minutes is a number"));
    let method = if args.iter().any(|a| a == "single") {
        StretchMethod::Single
    } else {
        StretchMethod::Bands
    };
    let window = args
        .get(6)
        .map_or(soundscape_core::stretch::DEFAULT_WINDOW_SECONDS, |w| {
            w.parse().expect("window is a number")
        });

    let bytes = std::fs::read(&args[1]).expect("read the input");
    let (rate, channels, samples) = read_wav(&bytes);
    let channels_out = channels.min(2);
    let samples: Vec<f32> = samples
        .chunks(channels)
        .flat_map(|frame| frame[..channels_out].to_vec())
        .collect();
    let settings = StretchSettings {
        factor,
        window_seconds: window,
        method,
        loop_at_end: false,
    };
    let stretcher = Stretcher::new(rate, channels_out as u32, settings);
    stretcher.append(samples);
    stretcher.finish_input();
    eprintln!(
        "{:.0} s song, {} band(s), {}",
        stretcher.song_seconds(),
        stretcher.band_count(),
        soundscape_core::stretch::stretched_length(stretcher.song_seconds(), factor)
    );

    let limit = (minutes * 60.0 * rate as f64) as usize * channels_out;
    let mut out: Vec<i16> = Vec::new();
    while out.len() < limit {
        let block = stretcher.next_block();
        if block.state != StretchState::Playing {
            break;
        }
        out.extend(block.samples.iter().map(|s| (s * 32767.0) as i16));
    }
    out.truncate(limit);
    write_wav(&args[2], rate, channels_out as u16, &out);
    eprintln!(
        "wrote {:.1} min to {}",
        out.len() as f64 / channels_out as f64 / rate as f64 / 60.0,
        args[2]
    );
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// (sample rate, channels, interleaved samples).
fn read_wav(b: &[u8]) -> (u32, usize, Vec<f32>) {
    assert!(
        &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE",
        "not a WAV file"
    );
    let (mut format, mut channels, mut rate, mut bits) = (0, 0, 0, 0);
    let mut at = 12;
    while at + 8 <= b.len() {
        let id = &b[at..at + 4];
        let size = u32_at(b, at + 4) as usize;
        let body = at + 8;
        if id == b"fmt " {
            format = u16_at(b, body);
            channels = u16_at(b, body + 2) as usize;
            rate = u32_at(b, body + 4);
            bits = u16_at(b, body + 14);
            if format == 0xFFFE {
                format = u16_at(b, body + 24);
            }
        } else if id == b"data" {
            let data = &b[body..(body + size).min(b.len())];
            let samples = match (format, bits) {
                (1, 16) => data
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                    .collect(),
                (1, 24) => data
                    .chunks_exact(3)
                    .map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0)
                    .collect(),
                (3, 32) => data
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect(),
                _ => panic!("unsupported WAV: format {format}, {bits} bits"),
            };
            return (rate, channels, samples);
        }
        at = body + size + (size & 1);
    }
    panic!("no audio in the WAV file");
}

fn write_wav(path: &str, rate: u32, channels: u16, samples: &[i16]) {
    let data = samples.len() as u32 * 2;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).expect("create the output"));
    let mut put = |bytes: &[u8]| f.write_all(bytes).expect("write the output");
    put(b"RIFF");
    put(&(36 + data).to_le_bytes());
    put(b"WAVEfmt ");
    put(&16u32.to_le_bytes());
    put(&1u16.to_le_bytes());
    put(&channels.to_le_bytes());
    put(&rate.to_le_bytes());
    put(&(rate * channels as u32 * 2).to_le_bytes());
    put(&(channels * 2).to_le_bytes());
    put(&16u16.to_le_bytes());
    put(b"data");
    put(&data.to_le_bytes());
    for s in samples {
        put(&s.to_le_bytes());
    }
}
