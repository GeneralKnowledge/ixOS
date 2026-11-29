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

    // A plain WAV holds at most 4 GiB of sound; stop there.
    // Whole frames only, so the data stays a multiple of the block size.
    let most = (u32::MAX as u64 - 36) / 2 / channels_out as u64 * channels_out as u64;
    let wanted = (minutes * 60.0 * rate as f64) as u64 * channels_out as u64;
    if wanted > most {
        eprintln!("only the first 4 GiB fit in a WAV file; writing that much");
    }
    let limit = wanted.min(most);
    let mut wav = Wav::create(&args[2], rate, channels_out as u16);
    while wav.samples < limit {
        let block = stretcher.next_block();
        if block.state != StretchState::Playing {
            break;
        }
        let room = (limit - wav.samples) as usize;
        let take = block.samples.len().min(room);
        wav.write(&block.samples[..take]);
    }
    let written = wav.samples;
    wav.finish();
    eprintln!(
        "wrote {:.1} min to {}",
        written as f64 / channels_out as f64 / rate as f64 / 60.0,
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

/// A 16-bit WAV written as it goes; the sizes are filled in at the end.
struct Wav {
    file: std::io::BufWriter<std::fs::File>,
    samples: u64,
}

impl Wav {
    fn create(path: &str, rate: u32, channels: u16) -> Self {
        let mut file =
            std::io::BufWriter::new(std::fs::File::create(path).expect("create the output"));
        let mut header = Vec::with_capacity(44);
        header.extend(b"RIFF");
        header.extend(0u32.to_le_bytes());
        header.extend(b"WAVEfmt ");
        header.extend(16u32.to_le_bytes());
        header.extend(1u16.to_le_bytes());
        header.extend(channels.to_le_bytes());
        header.extend(rate.to_le_bytes());
        header.extend((rate * channels as u32 * 2).to_le_bytes());
        header.extend((channels * 2).to_le_bytes());
        header.extend(16u16.to_le_bytes());
        header.extend(b"data");
        header.extend(0u32.to_le_bytes());
        file.write_all(&header).expect("write the output");
        Self { file, samples: 0 }
    }

    fn write(&mut self, samples: &[f32]) {
        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|s| ((s * 32767.0) as i16).to_le_bytes())
            .collect();
        self.file.write_all(&bytes).expect("write the output");
        self.samples += samples.len() as u64;
    }

    fn finish(mut self) {
        use std::io::{Seek, SeekFrom};
        // At most u32::MAX - 36 bytes were written (main stops there).
        let data = (self.samples * 2) as u32;
        self.file.flush().expect("write the output");
        let file = self.file.get_mut();
        file.seek(SeekFrom::Start(4)).expect("write the output");
        file.write_all(&(36 + data).to_le_bytes())
            .expect("write the output");
        file.seek(SeekFrom::Start(40)).expect("write the output");
        file.write_all(&data.to_le_bytes())
            .expect("write the output");
        self.file.flush().expect("write the output");
    }
}
