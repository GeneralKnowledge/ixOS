//! `file.inspect` (Workshop's first built-in capability, W0): reads one
//! file and describes it. Deterministic, no network, touches only its
//! input. It runs in a child process of its own (`relay work-child`,
//! [`crate::work_run`]), never inside the process that holds Relay's keys
//! and data, so a limit or a stop can end it at once.
//!
//! The report holds what the file *is* (its size, its type from its first
//! bytes, its SHA-256 and, for text, its line count), never what it says.

use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What `file.inspect` says about a file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub size: u64,
    /// From its first bytes: `png`, `jpeg`, `gif`, `pdf`, `zip`, `gzip`,
    /// `elf`, `text` (UTF-8 with no NUL) or `binary`.
    pub kind: String,
    /// Hex.
    pub sha256: String,
    /// For text only: how many `\n` it has, plus one if it doesn't end
    /// with one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<u64>,
}

/// What the report file in the work room is called.
pub const REPORT: &str = "report.json";
/// What the input file in the work room is called.
pub const INPUT: &str = "input";

fn sniff(head: &[u8]) -> Option<&'static str> {
    const MAGIC: &[(&[u8], &str)] = &[
        (b"\x89PNG\r\n\x1a\n", "png"),
        (b"\xff\xd8\xff", "jpeg"),
        (b"GIF87a", "gif"),
        (b"GIF89a", "gif"),
        (b"%PDF-", "pdf"),
        (b"PK\x03\x04", "zip"),
        (b"\x1f\x8b", "gzip"),
        (b"\x7fELF", "elf"),
    ];
    MAGIC
        .iter()
        .find(|(magic, _)| head.starts_with(magic))
        .map(|(_, kind)| *kind)
}

/// Reads `reader` to its end once, in 1 MiB pieces.
pub fn inspect(mut reader: impl Read) -> std::io::Result<Report> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    let mut newlines = 0u64;
    let mut last = None;
    let mut head: Vec<u8> = Vec::with_capacity(16);
    // Text until a NUL or a byte that isn't UTF-8; a character cut at a
    // piece's end is carried into the next.
    let mut text = true;
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let piece = &buf[..n];
        if head.len() < 16 {
            let room = 16 - head.len();
            head.extend_from_slice(&piece[..piece.len().min(room)]);
        }
        size += n as u64;
        hasher.update(piece);
        newlines += piece.iter().filter(|&&b| b == b'\n').count() as u64;
        last = piece.last().copied();
        if text {
            if piece.contains(&0) {
                text = false;
            } else {
                carry.extend_from_slice(piece);
                match std::str::from_utf8(&carry) {
                    Ok(_) => carry.clear(),
                    Err(e) if e.error_len().is_none() => {
                        let cut = e.valid_up_to();
                        carry.drain(..cut);
                    }
                    Err(_) => text = false,
                }
            }
        }
    }
    let text = text && carry.is_empty();
    let kind = match (sniff(&head), text) {
        (Some(kind), _) => kind,
        (None, true) => "text",
        (None, false) => "binary",
    };
    let lines = (kind == "text").then(|| newlines + u64::from(last.is_some_and(|b| b != b'\n')));
    Ok(Report {
        size,
        kind: kind.into(),
        sha256: crate::hex::hex(&hasher.finalize()),
        lines,
    })
}

/// The child process's whole work (`relay work-child ROOM`): inspects
/// `ROOM/input` and writes `ROOM/report.json`, through a temporary file,
/// so a report is there whole or not at all. Says nothing about the
/// content on failure.
pub fn child(room: &Path) -> Result<(), String> {
    let file = std::fs::File::open(room.join(INPUT)).map_err(|e| format!("input: {e}"))?;
    let report = inspect(std::io::BufReader::new(file)).map_err(|e| format!("reading: {e}"))?;
    let bytes = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    let partial = room.join("report.partial");
    std::fs::write(&partial, bytes).map_err(|e| format!("report: {e}"))?;
    std::fs::rename(&partial, room.join(REPORT)).map_err(|e| format!("report: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(bytes: &[u8]) -> Report {
        inspect(bytes).unwrap()
    }

    #[test]
    fn text_is_counted_and_hashed() {
        let r = of(b"one\ntwo\nthree\n");
        assert_eq!(r.kind, "text");
        assert_eq!(r.lines, Some(3));
        assert_eq!(r.size, 14);
        // `printf 'one\ntwo\nthree\n' | sha256sum`
        assert_eq!(
            r.sha256,
            "b6285c57e8797db5d4c51c80d6f11938afda9b11c6a003549709189e9b4b92a2"
        );
        assert_eq!(of(b"no newline").lines, Some(1));
        assert_eq!(of(b"").lines, Some(0));
        assert_eq!(of("café ☕\n".as_bytes()).kind, "text");
    }

    #[test]
    fn binaries_are_named_from_their_first_bytes() {
        assert_eq!(of(b"\x89PNG\r\n\x1a\nrest").kind, "png");
        assert_eq!(of(b"%PDF-1.7 ...").kind, "pdf");
        assert_eq!(of(b"%PDF-1.7 ...").lines, None);
        assert_eq!(of(b"a\0b").kind, "binary");
        assert_eq!(of(b"\xff\xfe\xfd").kind, "binary");
    }

    /// A character split across two reads is still text.
    #[test]
    fn a_character_cut_between_reads_is_still_text() {
        struct Dribble<'a>(&'a [u8]);
        impl Read for Dribble<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let Some((&b, rest)) = self.0.split_first() else {
                    return Ok(0);
                };
                out[0] = b;
                self.0 = rest;
                Ok(1)
            }
        }
        let r = inspect(Dribble("☕☕\n".as_bytes())).unwrap();
        assert_eq!(r.kind, "text");
        assert_eq!(r.lines, Some(1));
        // A file that ends inside a character isn't.
        assert_eq!(inspect(Dribble(b"ok\xe2\x98")).unwrap().kind, "binary");
    }
}
