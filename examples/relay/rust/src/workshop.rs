//! Relay Workshop (N8, experimental; docs/relay-workshop.md): one of the
//! person's devices asks another of their devices to do a piece of work,
//! and gets the result back.
//!
//! W1, this part: what this device can offer. A **capability** is a named,
//! versioned operation with a contract (its [`Descriptor`]): what goes in,
//! what comes out, its limits. The capabilities are built in, never
//! loaded from elsewhere, and none is offered until the person turns it on
//! here (`Record::work_offered`). Who may use one is a `work:` grant on
//! the device ([`crate::capability::WorkLevel`]), only ever for one of the
//! person's own devices.
//!
//! Nothing here runs work yet: tasks come in W2, the first worker
//! (`file.inspect`) in W3.

use serde::{Deserialize, Serialize};

use crate::capability::WorkLevel;
use crate::model::MAX_FILE_BYTES;
use crate::record::Record;
pub use crate::work::{Approval, Catalog, CatalogEntry, Hardware, Load};

/// Whether `name` is a capability name: two or more lowercase words of
/// letters and digits joined by dots, such as `file.inspect`, at most 48
/// characters. A grant or an offer with any other name is ignored.
pub fn valid_name(name: &str) -> bool {
    name.len() <= 48
        && name.contains('.')
        && name.split('.').all(|part| {
            part.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// A capability's contract: what a device says it will do, and within
/// which limits. Its own claim, to the devices that may use it; nothing
/// is granted because it is offered.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    /// Names the operation, not the tool behind it: `file.inspect`.
    pub name: String,
    /// The contract's version. An incompatible change takes the next one;
    /// a task for a version the worker doesn't run is refused.
    pub version: u16,
    /// For people: what it does, in a few words.
    pub summary: String,
    pub inputs: InputSpec,
    /// Named, typed and bounded; checked before a task is accepted.
    pub params: Vec<Param>,
    pub outputs: OutputSpec,
    pub limits: Limits,
    pub cancel: CancelKind,
    /// The implementation and its version, for the record of a task.
    pub worker: String,
    /// What the worker device can see of a task's contents. Every
    /// built-in worker is `Standard` today; the field is here so a
    /// confidential profile can be offered later without a new contract.
    #[serde(default)]
    pub privacy: PrivacyProfile,
}

/// What the device running a task can see of it
/// (docs/relay-confidential-compute.md). Only `Standard` exists in a
/// worker today: the others are named so a catalog from a later build
/// reads, and so a task can one day require one and be refused, never
/// quietly downgraded, where it isn't met.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrivacyProfile {
    /// Encrypted on the way, plain on the worker: its person and its
    /// operating system can see inputs and results. For your own devices.
    #[default]
    Standard,
    /// Computed on encrypted data (FHE): the worker never has the
    /// decryption key. The core confidential mode.
    Homomorphic,
    /// Secret shares across several independent devices (MPC): no one of
    /// them has the whole input, up to the collusion threshold.
    MultiParty,
    /// Attested confidential-computing hardware (a TEE): optional extra
    /// assurance or speed, never the default trust assumption.
    TrustedHardware,
}

/// The files a task sends with it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct InputSpec {
    pub min: u16,
    pub max: u16,
    /// Each input's largest size.
    pub max_bytes: u64,
}

/// What comes back.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OutputSpec {
    /// What the outputs are, for people: "a report".
    pub describes: String,
    /// All outputs together at most.
    pub max_bytes: u64,
}

/// One parameter a task may set.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub kind: ParamKind,
    pub required: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ParamKind {
    /// One of these words: a preset, never a command line.
    Choice(Vec<String>),
    Flag,
    Number {
        min: i64,
        max: i64,
    },
}

/// The most one task may use. A task can ask for less, never more.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_seconds: u32,
    /// Enforced only where the worker can (a child process on Linux).
    pub max_memory_mb: Option<u32>,
}

/// How quickly a running task stops when cancelled.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelKind {
    /// Within a second.
    Immediate,
    /// At its next step.
    AtStep,
}

/// The capabilities this build of Relay has, offered or not.
pub fn built_in() -> Vec<Descriptor> {
    vec![Descriptor {
        name: "file.inspect".into(),
        version: 1,
        summary: "Hashes and describes a file".into(),
        inputs: InputSpec {
            min: 1,
            max: 1,
            max_bytes: MAX_FILE_BYTES,
        },
        params: Vec::new(),
        outputs: OutputSpec {
            describes: "a report: size, hashes, type and metadata".into(),
            max_bytes: 64 * 1024,
        },
        limits: Limits {
            max_seconds: 300,
            max_memory_mb: None,
        },
        cancel: CancelKind::Immediate,
        worker: concat!("relay-core ", env!("CARGO_PKG_VERSION"), " built in").into(),
        privacy: PrivacyProfile::Standard,
    }]
}

/// The built-in capability called `name`, if this build has it.
pub fn find(name: &str) -> Option<Descriptor> {
    built_in().into_iter().find(|d| d.name == name)
}

/// One capability as this device has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCapability {
    pub descriptor: Descriptor,
    /// Whether this device offers it (to devices granted it).
    pub offered: bool,
}

/// Every built-in capability, and whether this device offers it.
pub fn local(record: &Record) -> Vec<LocalCapability> {
    built_in()
        .into_iter()
        .map(|descriptor| LocalCapability {
            offered: record.work_offered.contains(&descriptor.name),
            descriptor,
        })
        .collect()
}

/// The capabilities this device offers now.
pub fn offered(record: &Record) -> Vec<Descriptor> {
    local(record)
        .into_iter()
        .filter(|c| c.offered)
        .map(|c| c.descriptor)
        .collect()
}

/// Offers `name` here, or stops. Only a built-in capability can be
/// offered.
pub fn set_offered(record: &mut Record, name: &str, on: bool) -> Result<(), WorkError> {
    if find(name).is_none() {
        return Err(WorkError::UnknownCapability {
            name: name.to_string(),
        });
    }
    record.work_offered.retain(|n| n != name);
    if on {
        record.work_offered.push(name.to_string());
    }
    Ok(())
}

/// What `asker` may use here now: each capability offered here that it is
/// granted, with how its tasks are approved. Empty for a device that isn't
/// trusted, is a person's, or is granted nothing offered.
pub fn catalog_for(record: &Record, asker: &str) -> Vec<CatalogEntry> {
    offered(record)
        .into_iter()
        .filter_map(|descriptor| {
            let approval = match record.devices.work_level(asker, &descriptor.name) {
                WorkLevel::Off => return None,
                WorkLevel::EachTask => Approval::EachTask,
                WorkLevel::Automatic => Approval::Automatic,
            };
            Some(CatalogEntry {
                descriptor,
                approval,
            })
        })
        .collect()
}

/// Another device's catalog, as this one keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkCatalog {
    /// The device's endpoint id.
    pub device: String,
    pub entries: Vec<CatalogEntry>,
    pub hardware: Hardware,
    pub load: Load,
    /// When it was asked for, ms since the epoch.
    pub asked_ms: i64,
    /// Until when it holds.
    pub fresh_until_ms: i64,
}

impl WorkCatalog {
    pub(crate) fn new(device: String, catalog: Catalog, asked_ms: i64) -> Self {
        Self {
            device,
            entries: catalog.entries,
            hardware: catalog.hardware,
            load: catalog.load,
            asked_ms,
            fresh_until_ms: asked_ms + i64::from(catalog.fresh_for_s) * 1000,
        }
    }

    /// Whether it still holds at `now_ms`. Once it doesn't, ask again
    /// before relying on it.
    pub fn is_fresh(&self, now_ms: i64) -> bool {
        now_ms < self.fresh_until_ms
    }
}

/// Why a Workshop change wasn't made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkError {
    #[error("no capability {name}; this device has: {}", known_names())]
    UnknownCapability { name: String },
    #[error("{id} isn't a trusted device")]
    UnknownDevice { id: String },
    #[error("Workshop is for your own devices for now, not a person's")]
    PersonsDevice,
    #[error("{name} isn't marked as one of your devices; `relay mine {name} on` marks it")]
    NotMine { name: String },
    #[error("{0}")]
    Relay(#[from] crate::model::RelayError),
}

fn known_names() -> String {
    built_in()
        .into_iter()
        .map(|d| d.name)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_dotted_lowercase_words() {
        for name in ["file.inspect", "ai.inference", "media.transcode", "a.b2.c"] {
            assert!(valid_name(name), "{name}");
        }
        for name in [
            "",
            "file",
            ".inspect",
            "file.",
            "file..inspect",
            "File.inspect",
            "file.2x",
            "file/inspect",
            "file.inspect:auto",
            "../x.y",
            &"a.".repeat(30),
        ] {
            assert!(!valid_name(name), "{name}");
        }
    }

    #[test]
    fn every_built_in_is_well_formed() {
        let all = built_in();
        assert!(!all.is_empty());
        for d in &all {
            assert!(valid_name(&d.name), "{}", d.name);
            assert!(d.version >= 1);
            assert!(d.inputs.min <= d.inputs.max);
            assert!(d.limits.max_seconds > 0);
            assert_eq!(
                d.privacy,
                PrivacyProfile::Standard,
                "nothing stronger is built yet"
            );
            assert_eq!(all.iter().filter(|o| o.name == d.name).count(), 1);
        }
        assert_eq!(find("file.inspect").map(|d| d.version), Some(1));
        assert_eq!(find("shell.run"), None);
    }

    #[test]
    fn nothing_is_offered_until_turned_on() {
        let mut record = Record::default();
        assert!(offered(&record).is_empty());
        assert!(local(&record).iter().all(|c| !c.offered));
        set_offered(&mut record, "file.inspect", true).unwrap();
        set_offered(&mut record, "file.inspect", true).unwrap();
        assert_eq!(record.work_offered, ["file.inspect"]);
        assert_eq!(offered(&record)[0].name, "file.inspect");
        set_offered(&mut record, "file.inspect", false).unwrap();
        assert!(offered(&record).is_empty());
        assert_eq!(
            set_offered(&mut record, "shell.run", true),
            Err(WorkError::UnknownCapability {
                name: "shell.run".into()
            })
        );
        // A name from a newer build is kept in the record and offers
        // nothing here.
        record.work_offered.push("media.transcode".into());
        assert!(offered(&record).is_empty());
    }

    #[test]
    fn a_descriptor_survives_the_round_trip() {
        let d = find("file.inspect").unwrap();
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(serde_json::from_str::<Descriptor>(&json).unwrap(), d);
    }
}
