//! Capabilities (N5, docs/relay-capabilities.md): a service a device
//! offers to its trusted devices, each on its own protocol and behind its
//! own grant.
//!
//! - **Trust admits; it grants nothing.** Every capability is off for
//!   every device until the person turns it on for that device, and
//!   trusting a device again starts it with none.
//! - **Checked where it is used.** The service checks the grant when a
//!   connection opens and again on every request, so taking it away (or
//!   revoking the device) ends access at once.
//! - **Seen only by who may use it.** A device learns that another offers
//!   a capability only when it has the grant (the `offers` of a status
//!   answer), so a device without it can't tell the service exists.
//!
//! Grants are saved by name (`SavedDevice::grants`), so a new capability
//! needs no new field. The rights from before N5 (may send here, may ask,
//! introduces, sees the devices) keep their own fields.

/// A capability one device may grant another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum Capability {
    /// May open the sites this device shares (N6, `relay/web/1`).
    Sites,
}

impl Capability {
    pub const ALL: [Capability; 1] = [Capability::Sites];

    /// The name it is saved and offered by.
    pub fn name(self) -> &'static str {
        match self {
            Capability::Sites => "sites",
        }
    }

    /// The capability `name` names, if this version knows it. Names from a
    /// newer version are kept in the record but grant nothing here.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

/// What a `work:` grant lets a device do with one Workshop capability
/// (W1, docs/relay-workshop.md, "Permissions"). Saved in the same list as
/// the other grants, as `work:<capability>` (each task waits for this
/// device's person to approve it) or `work:<capability>:auto` (tasks run
/// once accepted), so it needs no field and no migration of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkLevel {
    /// May not see or use it.
    #[default]
    Off,
    /// May see it and submit tasks; each waits for approval here.
    EachTask,
    /// May see it and submit tasks that run without asking.
    Automatic,
}

const WORK: &str = "work:";
const AUTO: &str = ":auto";

impl WorkLevel {
    /// The grant name for `capability` at this level, or `None` for
    /// `Off`, which is saved as no name at all.
    pub fn grant_name(self, capability: &str) -> Option<String> {
        match self {
            WorkLevel::Off => None,
            WorkLevel::EachTask => Some(format!("{WORK}{capability}")),
            WorkLevel::Automatic => Some(format!("{WORK}{capability}{AUTO}")),
        }
    }

    /// The level that `grants` give for `capability`: the highest one
    /// named. Any other name, a capability's or a newer version's, gives
    /// nothing here.
    pub fn of(grants: &[String], capability: &str) -> WorkLevel {
        grants
            .iter()
            .filter_map(|g| work_grant(g))
            .filter(|(name, _)| *name == capability)
            .map(|(_, level)| level)
            .max_by_key(|level| *level as u8)
            .unwrap_or_default()
    }

    /// Whether this level lets the device see and submit.
    pub fn allows(self) -> bool {
        self != WorkLevel::Off
    }
}

/// The capability and level a saved grant name gives, if it is a `work:`
/// grant this version reads.
pub fn work_grant(name: &str) -> Option<(&str, WorkLevel)> {
    let rest = name.strip_prefix(WORK)?;
    let (capability, level) = match rest.strip_suffix(AUTO) {
        Some(capability) => (capability, WorkLevel::Automatic),
        None => (rest, WorkLevel::EachTask),
    };
    crate::workshop::valid_name(capability).then_some((capability, level))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_grants_name_a_capability_and_a_level() {
        assert_eq!(WorkLevel::Off.grant_name("file.inspect"), None);
        assert_eq!(
            WorkLevel::EachTask.grant_name("file.inspect").as_deref(),
            Some("work:file.inspect")
        );
        assert_eq!(
            WorkLevel::Automatic.grant_name("file.inspect").as_deref(),
            Some("work:file.inspect:auto")
        );
        let grants: Vec<String> = vec!["sites".into(), "work:file.inspect".into()];
        assert_eq!(WorkLevel::of(&grants, "file.inspect"), WorkLevel::EachTask);
        assert_eq!(WorkLevel::of(&grants, "ai.inference"), WorkLevel::Off);
        let both: Vec<String> = vec!["work:file.inspect:auto".into(), "work:file.inspect".into()];
        assert_eq!(WorkLevel::of(&both, "file.inspect"), WorkLevel::Automatic);
        // Anything else grants nothing.
        for name in [
            "work:",
            "work::auto",
            "work:File.Inspect",
            "work:file.inspect:later",
            "work:../x",
            "work:file",
            "sites",
            "workfile.inspect",
        ] {
            assert_eq!(work_grant(name), None, "{name}");
        }
        // A capability's grant isn't a Sites grant, or the other way round.
        assert_eq!(Capability::from_name("work:file.inspect"), None);
        assert_eq!(
            WorkLevel::of(&["sites".to_string()], "sites"),
            WorkLevel::Off
        );
    }

    #[test]
    fn names_round_trip_and_unknown_names_grant_nothing() {
        for c in Capability::ALL {
            assert_eq!(Capability::from_name(c.name()), Some(c));
        }
        assert_eq!(Capability::Sites.name(), "sites");
        assert_eq!(Capability::from_name("terminal"), None);
        assert_eq!(Capability::from_name(""), None);
    }
}
