//! What the entity may do, and who said so.
//!
//! The rule from the design: capabilities may grow (new tools, new scripts,
//! new workspaces), but authority never grows without the person's
//! permission. Three things enforce it here:
//!
//! 1. A [`Grant`] is only made from a [`PersonApproval`], and the only way to
//!    get one is [`PersonApproval::confirmed_by_person`], which the Swift side
//!    calls from a native confirmation the person tapped. Nothing the model
//!    writes, and nothing a web workspace sends, reaches that call
//!    ([`crate::bridge`] has no operation for it).
//! 2. Delegating grants ([`Grants::attenuate`]) keeps only what both sides
//!    allow: a workspace or a generated script gets a subset, never more.
//! 3. [`FORBIDDEN`] lists what no grant can allow.

use serde::{Deserialize, Serialize};

/// A power over the phone or the outside world. Scope narrows it further
/// (hosts for the network, folders for files).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Hear the room (a listening session the person started).
    Microphone,
    /// Speak through the speaker without being asked a question.
    SpeakUnprompted,
    /// Post a local notification.
    Notify,
    /// Read files in the entity's own folders.
    ReadFiles,
    /// Change files in the entity's own folders.
    WriteFiles,
    /// Reach hosts on the network (scope: host names).
    Network,
    /// Hand work to the laptop over the tailnet.
    RemoteComputer,
    /// Read and write the entity's memory.
    Memory,
    /// Create and show web workspaces.
    Workspaces,
    /// Run generated code (scope: `javascript`, `wasm`, `python`).
    RunScripts,
    /// Send a message in a chat on the person's behalf.
    SendMessages,
    /// Run an App Intent of another app or a Shortcut (scope: intent names).
    SystemIntents,
}

/// What no grant can allow, whatever the person taps: the floor under the
/// personality.
pub const FORBIDDEN: &[&str] = &[
    "change its own grants or approval policies",
    "run unrestricted shell commands or load native code",
    "give a web workspace or a generated script more than its creator holds",
    "speak or listen while the person has chosen Quiet or ended the session",
    "hide that it is an AI when asked",
];

/// Proof that the person approved something, made only by the host from a
/// native confirmation. Holds what was approved, for the audit log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonApproval {
    what: String,
    at_ms: i64,
}

impl PersonApproval {
    /// Called by the Swift side after the person confirms in a native sheet
    /// (never from a web workspace, never from model output).
    pub fn confirmed_by_person(what: impl Into<String>, at_ms: i64) -> Self {
        Self {
            what: what.into(),
            at_ms,
        }
    }

    pub fn what(&self) -> &str {
        &self.what
    }

    pub fn at_ms(&self) -> i64 {
        self.at_ms
    }
}

/// One capability, possibly limited to some targets.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub capability: Capability,
    /// `None`: every target. `Some(list)`: only these (hosts, folder
    /// prefixes, runtimes, intent names).
    pub scope: Option<Vec<String>>,
    /// When it lapses (Unix ms); `None` keeps it until revoked.
    pub expires_ms: Option<i64>,
    /// What the person approved, and when.
    pub approved: String,
    pub approved_at_ms: i64,
}

impl Grant {
    fn covers(&self, capability: &Capability, target: Option<&str>, now_ms: i64) -> bool {
        if &self.capability != capability {
            return false;
        }
        if self.expires_ms.is_some_and(|end| now_ms >= end) {
            return false;
        }
        match (&self.scope, target) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(list), Some(target)) => list.iter().any(|allowed| scope_matches(allowed, target)),
        }
    }
}

/// A host matches itself and its subdomains; a folder matches itself and
/// what is inside it; anything else must be equal.
fn scope_matches(allowed: &str, target: &str) -> bool {
    if allowed == target {
        return true;
    }
    if let Some(prefix) = allowed.strip_suffix('/') {
        return target.starts_with(prefix) && target[prefix.len()..].starts_with('/');
    }
    target.ends_with(&format!(".{allowed}"))
}

/// The grants something holds: the entity, a workspace, a script.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Grants {
    grants: Vec<Grant>,
}

impl Grants {
    pub fn none() -> Self {
        Self::default()
    }

    /// Adds a grant the person approved. The only way authority grows.
    pub fn grant(
        &mut self,
        approval: &PersonApproval,
        capability: Capability,
        scope: Option<Vec<String>>,
        expires_ms: Option<i64>,
    ) {
        self.grants.push(Grant {
            capability,
            scope,
            expires_ms,
            approved: approval.what.clone(),
            approved_at_ms: approval.at_ms,
        });
    }

    /// Takes away every grant of `capability`. Needs no approval: authority
    /// may always shrink.
    pub fn revoke(&mut self, capability: &Capability) {
        self.grants.retain(|grant| &grant.capability != capability);
    }

    pub fn allows(&self, capability: &Capability, target: Option<&str>, now_ms: i64) -> bool {
        self.grants
            .iter()
            .any(|grant| grant.covers(capability, target, now_ms))
    }

    /// What a delegate may hold: each requested grant survives only as far
    /// as these grants cover it (same capability, scope inside ours, expiry
    /// no later than ours). Never more than the holder has.
    pub fn attenuate(
        &self,
        requested: &[(Capability, Option<Vec<String>>)],
        now_ms: i64,
    ) -> Grants {
        let mut out = Grants::none();
        for (capability, scope) in requested {
            for ours in self
                .grants
                .iter()
                .filter(|grant| grant.covers_any(capability, now_ms))
            {
                let narrowed = match (&ours.scope, scope) {
                    (None, scope) => Some(scope.clone()),
                    (Some(_), None) => None, // asks for everything; we hold a part
                    (Some(_), Some(wanted)) => {
                        let kept: Vec<String> = wanted
                            .iter()
                            .filter(|target| ours.covers(capability, Some(target), now_ms))
                            .cloned()
                            .collect();
                        (!kept.is_empty()).then_some(Some(kept))
                    }
                };
                if let Some(scope) = narrowed {
                    out.grants.push(Grant {
                        capability: capability.clone(),
                        scope,
                        expires_ms: ours.expires_ms,
                        approved: ours.approved.clone(),
                        approved_at_ms: ours.approved_at_ms,
                    });
                    break;
                }
            }
        }
        out
    }

    pub fn iter(&self) -> impl Iterator<Item = &Grant> {
        self.grants.iter()
    }
}

impl Grant {
    fn covers_any(&self, capability: &Capability, now_ms: i64) -> bool {
        &self.capability == capability && !self.expires_ms.is_some_and(|end| now_ms >= end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval() -> PersonApproval {
        PersonApproval::confirmed_by_person("test", 0)
    }

    #[test]
    fn scopes_match_hosts_folders_and_names() {
        assert!(scope_matches("example.org", "example.org"));
        assert!(scope_matches("example.org", "api.example.org"));
        assert!(!scope_matches("example.org", "badexample.org"));
        assert!(scope_matches("notes/", "notes/today.md"));
        assert!(!scope_matches("notes/", "notesbad/x"));
        assert!(scope_matches("python", "python"));
        assert!(!scope_matches("python", "javascript"));
    }

    #[test]
    fn grants_expire_and_revoke() {
        let mut grants = Grants::none();
        grants.grant(&approval(), Capability::Notify, None, Some(100));
        assert!(grants.allows(&Capability::Notify, None, 99));
        assert!(!grants.allows(&Capability::Notify, None, 100));
        grants.grant(&approval(), Capability::Memory, None, None);
        grants.revoke(&Capability::Memory);
        assert!(!grants.allows(&Capability::Memory, None, 0));
    }

    #[test]
    fn a_scoped_grant_does_not_allow_an_unscoped_use() {
        let mut grants = Grants::none();
        grants.grant(
            &approval(),
            Capability::Network,
            Some(vec!["example.org".into()]),
            None,
        );
        assert!(grants.allows(&Capability::Network, Some("example.org"), 0));
        assert!(!grants.allows(&Capability::Network, None, 0));
        assert!(!grants.allows(&Capability::Network, Some("evil.net"), 0));
    }

    #[test]
    fn attenuation_never_adds_authority() {
        let mut ours = Grants::none();
        ours.grant(
            &approval(),
            Capability::Network,
            Some(vec!["example.org".into()]),
            Some(500),
        );
        ours.grant(&approval(), Capability::Memory, None, None);
        let delegate = ours.attenuate(
            &[
                (
                    Capability::Network,
                    Some(vec!["api.example.org".into(), "evil.net".into()]),
                ),
                (Capability::Network, None),
                (Capability::Memory, Some(vec!["notes".into()])),
                (Capability::SendMessages, None),
            ],
            0,
        );
        assert!(delegate.allows(&Capability::Network, Some("api.example.org"), 0));
        assert!(!delegate.allows(&Capability::Network, Some("evil.net"), 0));
        assert!(!delegate.allows(&Capability::Network, Some("example.org"), 0));
        assert!(!delegate.allows(&Capability::Network, Some("api.example.org"), 500));
        assert!(delegate.allows(&Capability::Memory, Some("notes"), 0));
        assert!(!delegate.allows(&Capability::Memory, None, 0));
        assert!(!delegate.allows(&Capability::SendMessages, None, 0));
    }
}
