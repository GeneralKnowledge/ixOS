//! Per-project harness settings the person chooses, kept in the project's
//! hidden `.harness/settings.json`. Only the network switch for now: off
//! unless the person turns it on for that project (plan H7).

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

const DIR: &str = ".harness";
const FILE: &str = "settings.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Python may reach the internet in this project.
    pub network: bool,
}

/// The project's settings; the defaults (network off) when the file is
/// missing or unreadable.
pub fn read(root: &Path) -> Settings {
    std::fs::read(root.join(DIR).join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Saves the settings atomically (write to a temporary file, then rename).
pub fn write(root: &Path, settings: &Settings) -> io::Result<()> {
    let dir = root.join(DIR);
    std::fs::create_dir_all(&dir)?;
    let partial = dir.join(format!("{FILE}.partial"));
    let bytes = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_is_off_until_the_person_turns_it_on() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!read(dir.path()).network);
        write(dir.path(), &Settings { network: true }).unwrap();
        assert!(read(dir.path()).network);
        std::fs::write(dir.path().join(DIR).join(FILE), b"not json").unwrap();
        assert!(!read(dir.path()).network);
    }
}
