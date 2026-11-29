//! Group chats (N7, first part; examples/relay/docs/relay-groups.md).
//!
//! A group is a record every member keeps (`Record::groups`, the `groups`
//! table): its id, name, admin and members, raised by one `version` on
//! every change. Only the admin changes it, by sending the whole record
//! (`GroupUpdate`) to every member, old and new; a member keeps the
//! highest version it was sent by the admin. Any member can leave
//! (`GroupLeave`).
//!
//! A message to a group goes once to each other member, on
//! `relay/device/1`, through Relay's outbox: the same per-recipient queue,
//! retries, exactly-once and mailbox as a message to one device. So each
//! copy is encrypted end to end by the connection it travels on (or sealed
//! to the member's mailbox key), there is no host, and a removed member
//! simply isn't sent to again. No group key, no new cryptography.
//!
//! The conversation is `group:<id>` on chat-core's engine, its messages
//! rows of Relay's database like a device conversation's
//! ([`crate::device_chat`]). Which members have a message is kept per
//! member (`group_delivered`), for "Delivered to 2 of 3".
//!
//! Members introduced by the admin (group contacts) are sent to like
//! trusted devices, for group items only ([`Record::is_group_contact`]).
//!
//! A photo or file in a group is a message with one attachment, sent the
//! way files go to one trusted device: its content goes into the blob
//! store once, and each member's copy (`Payload::GroupFile`) offers it,
//! held by the copy's own tag until that copy ends. The member fetches it
//! verified by its BLAKE3 hash, which is the attachment's id on every
//! device, and takes it as a group item, by the same rules as a message.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Weak};

use chat_core::{
    Attachment, ChatError, ChatRepo, Message, MessageStatus, OutgoingMessage, RemoteConversation,
    RemoteStream, EVENT_AUTHOR_ID,
};
use forge_net::CancelHandle;
use forge_runtime::{lock, now_ms};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::device_chat::{chat_error, Conversations, PeerLog, PeerMessage, ME};
use crate::hex::{hex, unhex};
use crate::model::RelayError;
use crate::outbox::{new_id, Payload};
use crate::record::Record;
use crate::trust::{SavedDevice, SavedTrust};
use crate::RelayCore;

/// The most members a group has, the admin included, while each message
/// goes once to each member.
pub const MAX_MEMBERS: usize = 32;
/// The most messages held for one group while its update is on the way.
const MOST_HELD: usize = 200;
/// Updates kept waiting for a handover, per group.
const MOST_WAITING: usize = 8;
/// A change made from a group read before another change landed.
const CHANGED_MEANWHILE: &str = "The group changed meanwhile: try again";
/// How long a held message waits for the update that explains it.
const HELD_FOR_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The most deleted groups remembered (`Record::deleted_groups`), so a
/// late update doesn't bring one back; the oldest is forgotten first.
pub const MOST_DELETED: usize = 256;
const PREFIX: &str = "group:";
/// How an event line's id starts ([`Record::group_events`]). A member's
/// message id never does, so a message can't take an event's place.
const EVENT_ID: &str = "relay:event:";

/// The conversation id of group `id` (32 hex characters).
pub fn group_conversation(id: &str) -> String {
    format!("{PREFIX}{id}")
}

/// The conversation id of group `group_id`, for the app.
#[uniffi::export]
pub fn group_conversation_id(group_id: String) -> String {
    group_conversation(&group_id)
}

/// The group a conversation id names, if it names one.
pub fn conversation_group(conversation_id: &str) -> Option<&str> {
    conversation_id
        .strip_prefix(PREFIX)
        .filter(|id| is_group_id(id))
}

/// Whether `id` can be a group's id: 16 bytes in lowercase hex.
pub(crate) fn is_group_id(id: &str) -> bool {
    id.len() == 32 && id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

fn is_endpoint_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric())
}

/// One member of a group: its device's key, and the name the admin knows
/// it by.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GroupMember {
    pub endpoint_id: String,
    pub name: String,
}

/// A group as this device keeps it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SavedGroup {
    /// 16 random bytes, hex, chosen by the admin.
    pub id: String,
    pub name: String,
    /// The endpoint id of the device that made it: the only one that
    /// changes it.
    pub admin: String,
    /// Everyone in it, the admin included, in the order added.
    pub members: Vec<GroupMember>,
    /// Raised by one on every change by the admin.
    pub version: u64,
    /// This device left, or was removed: the conversation stays, read-only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left: bool,
    /// This device left by itself (Leave Group): an update from the admin
    /// that still lists it, sent before it heard, doesn't bring it back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left_by_me: bool,
    /// When this device first took the group (ms; kept here, never
    /// sent), and when each member it saw go was dropped. A message held
    /// from a sender the current version leaves out may still be
    /// explained by an older update on its way (by mailbox, say) that
    /// names the sender, but only if it came before the sender went: a
    /// later change, a rename say, doesn't move that line.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub joined_at: i64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub removed_at: BTreeMap<String, i64>,
    /// On the admin: members whose copy of this version ended without
    /// being taken (an older build refused it, say). Each gets the group
    /// again ahead of the admin's next message, so a member that missed
    /// it isn't left holding the group's messages unseen. Kept here, never
    /// sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behind: Vec<String>,
    /// Admins this device saw hand the group on, oldest first. An older
    /// update arriving late explains held messages only if its admin is
    /// one this device has had. Kept here, never sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub former_admins: Vec<String>,
    /// Newer updates from a member that isn't admin here yet: one whose
    /// handover to it is still on the way (handovers can arrive out of
    /// order). Each is taken once the handover makes its sender admin,
    /// and dropped once a version reaches it. Kept here, never sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<(String, SavedGroup)>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

impl SavedGroup {
    pub fn member(&self, endpoint_id: &str) -> Option<&GroupMember> {
        self.members.iter().find(|m| m.endpoint_id == endpoint_id)
    }

    /// The members other than `me`.
    pub fn others<'a>(&'a self, me: &'a str) -> impl Iterator<Item = &'a GroupMember> + 'a {
        self.members.iter().filter(move |m| m.endpoint_id != me)
    }

    /// The group as it goes to members: without this device's own `left`.
    fn shared(&self) -> SavedGroup {
        SavedGroup {
            left: false,
            left_by_me: false,
            ..self.clone()
        }
    }

    /// Checks a group that came from another device, and makes its names
    /// safe to show.
    fn checked(mut self) -> Result<Self, RelayError> {
        let bad = |why: &str| RelayError::Declined {
            reason: format!("A group update that can't be used: {why}"),
        };
        if !is_group_id(&self.id) {
            return Err(bad("its id"));
        }
        if self.members.is_empty() || self.members.len() > MAX_MEMBERS {
            return Err(bad("its number of members"));
        }
        let mut seen = std::collections::HashSet::new();
        for m in &mut self.members {
            if !is_endpoint_id(&m.endpoint_id) || !seen.insert(m.endpoint_id.clone()) {
                return Err(bad("a member"));
            }
            m.name = crate::device::clean_offered_name(&m.name, "Unnamed device");
        }
        if self.member(&self.admin).is_none() {
            return Err(bad("its admin isn't a member"));
        }
        self.name = crate::device::clean_offered_name(&self.name, "Group");
        self.left = false;
        self.left_by_me = false;
        Ok(self)
    }
}

/// What a group item from another device says, on the wire or from the
/// mailbox.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GroupItem {
    Message {
        group: String,
        message: PeerMessage,
    },
    Update(SavedGroup),
    Leave {
        group: String,
    },
    /// A photo or file a member sent, message `id`: fetched, verified and
    /// saved at `path` on this device before it is taken. `created` when
    /// that saving made the file (false: one already there with the same
    /// content, which another attachment may use, so it is never removed
    /// for this one).
    File {
        group: String,
        id: String,
        attachment: Attachment,
        path: PathBuf,
        created: bool,
    },
}

impl GroupItem {
    /// The group the item is for.
    pub(crate) fn group(&self) -> &str {
        match self {
            GroupItem::Message { group, .. }
            | GroupItem::Leave { group }
            | GroupItem::File { group, .. } => group,
            GroupItem::Update(update) => &update.id,
        }
    }
}

impl Record {
    /// Whether `endpoint_id` is a member of a group this device is in
    /// without being paired here: introduced by the group's admin, it is
    /// reached and taken from for group items only. A device revoked or
    /// forgotten here never is.
    pub fn is_group_contact(&self, endpoint_id: &str) -> bool {
        self.devices.get(endpoint_id).is_none()
            && self
                .groups
                .iter()
                .any(|g| !g.left && g.member(endpoint_id).is_some())
    }

    /// A group contact as the outbox dials it: what this device has
    /// learned about it, or its name from the group if nothing yet.
    pub fn group_contact(&self, endpoint_id: &str) -> Option<SavedDevice> {
        if !self.is_group_contact(endpoint_id) {
            return None;
        }
        if let Some(known) = self.group_contacts.get(endpoint_id) {
            return Some(known.clone());
        }
        let name = self
            .groups
            .iter()
            .filter(|g| !g.left)
            .find_map(|g| g.member(endpoint_id))
            .map(|m| m.name.clone())
            .unwrap_or_default();
        let mut fresh = crate::trust::Devices::default();
        fresh.trust(endpoint_id, &name, 0);
        fresh.list.pop()
    }

    /// Who group item `payload` for `to` goes to when `to` isn't paired
    /// here: a group contact, or for this device's leaving, a member of
    /// the group it has just left (the group no longer makes it a contact,
    /// but it should still hear).
    pub fn group_recipient(&self, payload: &Payload, to: &str) -> Option<SavedDevice> {
        match payload {
            // The group deleted since: what this device learned about
            // the contact still reaches it.
            Payload::GroupLeave { group }
                if self.devices.get(to).is_none() && self.group(group).is_none() =>
            {
                self.deleted_groups
                    .iter()
                    .any(|g| g == group)
                    .then(|| self.group_contacts.get(to).cloned())
                    .flatten()
            }
            // A handover still owed after the group was deleted here (queued
            // as this device left, or passed on after): to a member the
            // handover itself names.
            Payload::GroupUpdate { group: sent }
                if self.devices.get(to).is_none()
                    && self.group(&sent.id).is_none()
                    && self.deleted_groups.contains(&sent.id) =>
            {
                let name = sent.member(to)?.name.clone();
                if let Some(known) = self.group_contacts.get(to) {
                    return Some(known.clone());
                }
                let mut fresh = crate::trust::Devices::default();
                fresh.trust(to, &name, 0);
                fresh.list.pop()
            }
            Payload::GroupLeave { group } if self.devices.get(to).is_none() => {
                let name = self.group(group)?.member(to)?.name.clone();
                if let Some(known) = self.group_contacts.get(to) {
                    return Some(known.clone());
                }
                let mut fresh = crate::trust::Devices::default();
                fresh.trust(to, &name, 0);
                fresh.list.pop()
            }
            // The admin's handover as it leaves: to the members it hands
            // the group to, though leaving made them no longer contacts.
            // Only the handover itself (the version this device left at)
            // and only to a member it hands the group to: not an older
            // update still queued for someone removed before.
            Payload::GroupUpdate { group: sent }
                if self.devices.get(to).is_none()
                    && self.group(&sent.id).is_some_and(|g| {
                        g.left_by_me && g.version == sent.version && g.member(to).is_some()
                    }) =>
            {
                let name = sent.member(to)?.name.clone();
                if let Some(known) = self.group_contacts.get(to) {
                    return Some(known.clone());
                }
                let mut fresh = crate::trust::Devices::default();
                fresh.trust(to, &name, 0);
                fresh.list.pop()
            }
            // An older update still queued for a member the group no
            // longer lists, that still names it: not through another group
            // it's in. Its removal (an update that leaves it out) still goes.
            Payload::GroupUpdate { group: sent }
                if self.devices.get(to).is_none()
                    && sent.member(to).is_some()
                    && self
                        .group(&sent.id)
                        .is_some_and(|g| sent.version < g.version && g.member(to).is_none()) =>
            {
                None
            }
            _ if payload.is_group() => self.group_contact(to),
            _ => None,
        }
    }

    /// Whether `payload` is a message or file in a group that `to` is no
    /// longer in (removed after it was queued, or it left), or that this
    /// device has left since (it sends nothing more there): its copy isn't
    /// sent. An update or a leave still goes, to tell it.
    pub(crate) fn not_in_group(&self, payload: &Payload, to: &str) -> bool {
        match payload {
            Payload::GroupMessage { group, .. } | Payload::GroupFile { group, .. } => self
                .group(group)
                .is_none_or(|g| g.left || g.member(to).is_none()),
            _ => false,
        }
    }

    /// A group contact was reached, or said where it can be reached and
    /// gave its mailbox.
    pub(crate) fn group_contact_met(
        &mut self,
        endpoint_id: &str,
        at: &[String],
        told: &[String],
        route: Option<crate::resolver::RouteKind>,
        mailbox: Option<crate::mailbox::PeerMailbox>,
        now_ms: i64,
    ) {
        // Former contacts stay listed (a few at most): the mailbox
        // collector takes their deposit passes back on every round.
        if self.group_contacts.get(endpoint_id).is_none() {
            let Some(fresh) = self.group_contact(endpoint_id) else {
                return;
            };
            self.group_contacts.list.push(fresh);
        }
        self.group_contacts.seen_at(endpoint_id, at, now_ms);
        self.group_contacts
            .met(endpoint_id, told, route, mailbox, now_ms);
    }

    pub fn group(&self, id: &str) -> Option<&SavedGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    fn group_mut(&mut self, id: &str) -> Option<&mut SavedGroup> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    /// Takes a group item from `from`; `me` is this device's endpoint id.
    /// An item that isn't allowed is refused, in words for the sender.
    pub(crate) fn take_group_item(
        &mut self,
        c: &mut Conversations<'_>,
        me: &str,
        from: &str,
        item: GroupItem,
    ) -> Result<(), RelayError> {
        let refuse = |reason: &str| {
            Err(RelayError::Declined {
                reason: reason.into(),
            })
        };
        if self.deleted_groups.iter().any(|g| g == item.group()) {
            // Deleted here: taken, so the sender stops, and dropped, so a
            // late update (from a mailbox, say) doesn't bring it back. A
            // file saved for it goes, unless it was here already.
            //
            // But a handover to this device that crossed its leaving (from
            // the device that was its admin here) is passed on, as `hand_on_if_left` would
            // have: the group must keep an admin that is in it.
            if let GroupItem::Update(update) = &item {
                // Only from the device that was its admin here.
                let known = self
                    .deleted_group_admins
                    .get(&update.id)
                    .is_some_and(|admin| admin == from);
                if known && update.member(me).is_some() {
                    if let Some(handed) = handed_over(update, me) {
                        for member in handed.others(me) {
                            let trusted_or_unpaired = self
                                .devices
                                .get(&member.endpoint_id)
                                .is_none_or(|d| d.trust == SavedTrust::Trusted);
                            if trusted_or_unpaired {
                                self.queue_message(
                                    &new_id(),
                                    &member.endpoint_id,
                                    Payload::GroupUpdate {
                                        group: handed.shared(),
                                    },
                                    now_ms(),
                                );
                            }
                        }
                    }
                }
            }
            if let GroupItem::File {
                path,
                created: true,
                ..
            } = &item
            {
                if !crate::store::file_in_use(c.connection(), path)? {
                    crate::device::remove_placed(path);
                }
            }
            return Ok(());
        }
        match item {
            GroupItem::Message { group, message } => {
                if !usable_id(&message.id) {
                    return refuse("A message id that isn't usable");
                }
                let body = crate::model::clean_note(&message.body)?;
                let taken = Taken {
                    id: message.id,
                    body,
                    reply_to: message.reply_to,
                    file: None,
                    created: false,
                };
                self.take_member_message(c, from, &group, taken)
            }
            GroupItem::File {
                group,
                id,
                attachment,
                path,
                created,
            } => {
                if !usable_id(&id) {
                    return refuse("A message id that isn't usable");
                }
                let taken = Taken {
                    id,
                    body: String::new(),
                    reply_to: None,
                    file: Some((attachment, path)),
                    created,
                };
                self.take_member_message(c, from, &group, taken)
            }
            GroupItem::Update(update) => {
                let update = update.checked()?;
                let mine = update.member(me).is_some();
                let paired = self
                    .devices
                    .get(from)
                    .is_some_and(|d| d.trust == SavedTrust::Trusted);
                let id = update.id.clone();
                match self.group_mut(&update.id) {
                    Some(g) => {
                        let had = from == g.admin || g.former_admins.iter().any(|a| a == from);
                        if update.version < g.version {
                            // Older, arriving late (by mailbox, say): it
                            // may explain a message held before the
                            // version this device has left its sender out.
                            // Only from an admin this device has had (it
                            // may have handed over since): an update can't
                            // make its sender admin by naming it.
                            if had && from == update.admin {
                                return self.release_held(c, &id, Some(&update.members));
                            }
                            return refuse("Only the group's admin changes it");
                        }
                        // The admin as this device has it: an admin
                        // leaving names the next one in the same update.
                        if g.admin != from {
                            // A newer one from a member may follow a
                            // handover to it that hasn't arrived: it waits
                            // for that, rather than being lost.
                            if update.version > g.version && g.member(from).is_some() {
                                wait_for_handover(&mut g.waiting, from, update);
                                return Ok(());
                            }
                            return refuse("Only the group's admin changes it");
                        }
                        if update.version == g.version {
                            // Already here: a retry.
                            return Ok(());
                        }
                        let before = g.clone();
                        // Leaving is this device's own choice: an update
                        // the admin sent before it heard doesn't undo it.
                        // It holds only while the roster this replaces still
                        // names this device: once a handover took it out, a
                        // newer roster naming it is the admin adding it back.
                        let left_by_me = g.left_by_me && mine && g.member(me).is_some();
                        let mut removed_at = std::mem::take(&mut g.removed_at);
                        let now = now_ms();
                        for m in &g.members {
                            if update.member(&m.endpoint_id).is_none() {
                                removed_at.entry(m.endpoint_id.clone()).or_insert(now);
                            }
                        }
                        removed_at.retain(|e, _| update.member(e).is_none());
                        let mut former_admins = std::mem::take(&mut g.former_admins);
                        if update.admin != g.admin && !former_admins.contains(&g.admin) {
                            former_admins.push(g.admin.clone());
                        }
                        let mut waiting = std::mem::take(&mut g.waiting);
                        waiting.retain(|(_, u)| u.version > update.version);
                        *g = SavedGroup {
                            left: !mine || left_by_me,
                            left_by_me,
                            joined_at: g.joined_at,
                            removed_at,
                            former_admins,
                            waiting,
                            ..update
                        };
                        let after = g.clone();
                        // What changed, as lines in the conversation; none
                        // while this device stays out of the group.
                        if !(before.left && after.left) {
                            let events = self.group_events(&before, &after, me);
                            add_group_events(c, &id, events)?;
                        }
                    }
                    // Not added, or already removed before it arrived:
                    // nothing to keep.
                    None if !mine => {}
                    // New here: it must come from the admin it names. A
                    // handover from a paired device can come before the
                    // group itself (by mailbox, say): it waits for it.
                    None if from != update.admin => {
                        if !paired {
                            return refuse("Only the group's admin changes it");
                        }
                        // At most `MOST_WAITING` for each group: handovers
                        // for one group don't push out another's.
                        let (mut this, rest): (Vec<_>, Vec<_>) =
                            std::mem::take(&mut self.early_updates)
                                .into_iter()
                                .partition(|(_, u)| u.id == update.id);
                        wait_for_handover(&mut this, from, update);
                        self.early_updates = rest;
                        self.early_updates.extend(this);
                        return Ok(());
                    }
                    // A group is new here only from a device paired here:
                    // a group contact can't make itself an admin and bring
                    // others in as contacts.
                    None if !paired => {
                        return refuse("A group comes only from a device paired with this one");
                    }
                    None => {
                        // A handover that came first waits on the group now.
                        let (early, rest): (Vec<_>, Vec<_>) =
                            std::mem::take(&mut self.early_updates)
                                .into_iter()
                                .partition(|(_, u)| u.id == update.id);
                        self.early_updates = rest;
                        // Only those newer than the group as it comes: an
                        // older one would stop the chain at its replay.
                        let early = early
                            .into_iter()
                            .filter(|(_, u)| u.version > update.version)
                            .collect();
                        self.groups.push(SavedGroup {
                            joined_at: now_ms(),
                            waiting: early,
                            ..update
                        })
                    }
                }
                // Held messages go against this roster first: a waiting
                // handover taken next may leave out a sender it explains.
                let released = self.release_held(c, &id, None);
                // One that waited for this handover is taken now (and so
                // on, along a chain of handovers).
                let next = self.group_mut(&id).and_then(|g| {
                    let at = g.waiting.iter().position(|(f, _)| *f == g.admin)?;
                    Some(g.waiting.remove(at))
                });
                if let Some((from, update)) = next {
                    // Its own refusal doesn't undo this one.
                    let _ = self.take_group_item(c, me, &from, GroupItem::Update(update));
                }
                self.hand_on_if_left(c, &id, me)?;
                released
            }
            GroupItem::Leave { group } => {
                let Some(g) = self.group(&group) else {
                    return Ok(());
                };
                // An admin's Leave crossed a handover to it (it left
                // before it heard): it stays listed until it hands the
                // group on, so the group isn't left without an admin. Its
                // line comes with that handover ("X left. Y is now the
                // admin"), not here.
                let Some(member) = g.member(from).filter(|_| from != me && from != g.admin) else {
                    // Not a member (any more): a retry, say.
                    return Ok(());
                };
                let line = (!g.left).then(|| {
                    let name = self.shown_member(member, me);
                    (
                        format!("{}left:{from}", event_id(g)),
                        format!("{name} left"),
                    )
                });
                if let Some(g) = self.group_mut(&group) {
                    g.members.retain(|m| m.endpoint_id != from);
                    g.removed_at.insert(from.to_string(), now_ms());
                }
                add_group_events(c, &group, line.into_iter().collect())
            }
        }
    }

    /// A handover made this device admin of group `id` after it had left
    /// (the two crossed): it hands the group on at once, as leaving as
    /// admin does, so the others aren't left with an admin that's gone.
    /// Its line is the one leaving as admin writes ("You left. Y is now
    /// the admin").
    fn hand_on_if_left(
        &mut self,
        c: &mut Conversations<'_>,
        id: &str,
        me: &str,
    ) -> Result<(), RelayError> {
        let Some((before, handed)) = self
            .group(id)
            .filter(|g| g.left_by_me)
            .and_then(|g| Some((g.clone(), handed_over(g, me)?)))
        else {
            return Ok(());
        };
        let events = self.group_events(&before, &handed, me);
        let to: Vec<String> = handed
            .others(me)
            .filter(|m| {
                self.devices
                    .get(&m.endpoint_id)
                    .is_none_or(|d| d.trust == SavedTrust::Trusted)
            })
            .map(|m| m.endpoint_id.clone())
            .collect();
        for member in &to {
            self.queue_message(
                &new_id(),
                member,
                Payload::GroupUpdate {
                    group: handed.shared(),
                },
                now_ms(),
            );
        }
        if let Some(g) = self.group_mut(id) {
            *g = handed;
        }
        add_group_events(c, id, events)
    }

    /// Takes a message from `from` in `group`: added when it is a member,
    /// held when the update that would explain it may still be on its way,
    /// refused when this device has left the group.
    fn take_member_message(
        &mut self,
        c: &mut Conversations<'_>,
        from: &str,
        group: &str,
        taken: Taken,
    ) -> Result<(), RelayError> {
        let member = match self.group(group) {
            Some(g) if g.left => {
                return Err(RelayError::Declined {
                    reason: "This device has left the group".into(),
                })
            }
            Some(g) => g.member(from).cloned(),
            None => None,
        };
        let Some(member) = member else {
            // The admin's update that adds the group or the sender may not
            // have arrived yet (it travels separately): the message waits
            // here for it, so the sender's copy isn't lost. One the update
            // never explains expires (a file with it).
            let mut kept = serde_json::json!({ "body": taken.body, "reply_to": taken.reply_to });
            if let Some((attachment, path)) = &taken.file {
                kept["attachment"] = serde_json::to_value(attachment).unwrap_or_default();
                kept["path"] = path.to_string_lossy().into_owned().into();
                kept["created"] = taken.created.into();
            }
            if crate::store::hold_group_message(
                c.connection(),
                group,
                from,
                &taken.id,
                &kept.to_string(),
                now_ms(),
                MOST_HELD,
            )? {
                return Ok(());
            }
            return Err(RelayError::Declined {
                reason: "You aren't a member of that group here".into(),
            });
        };
        self.add_group_message(c, group, from, &member.name, taken)
    }

    /// Deletes group `id`, which this device has left or was removed
    /// from: its record, its conversation and messages, and the messages
    /// held for it. It is remembered as deleted, so a later item for it is
    /// dropped. Returns the files that only it used, to remove once this
    /// is saved: its attachments' and its held files' (a held file only
    /// when saving it made it), unless another attachment, a held message
    /// or the history still names it.
    pub(crate) fn delete_group(
        &mut self,
        c: &mut Conversations<'_>,
        id: &str,
    ) -> Result<Vec<PathBuf>, RelayError> {
        let g = self.group(id).ok_or_else(|| no_group(id))?;
        if !g.left {
            return Err(RelayError::Declined {
                reason: "Leave the group first".into(),
            });
        }
        let admin = g.admin.clone();
        self.groups.retain(|g| g.id != id);
        self.deleted_groups.retain(|g| g != id);
        self.deleted_groups.push(id.to_string());
        let extra = self.deleted_groups.len().saturating_sub(MOST_DELETED);
        self.deleted_groups.drain(..extra);
        self.deleted_group_admins.insert(id.to_string(), admin);
        let kept = &self.deleted_groups;
        self.deleted_group_admins.retain(|g, _| kept.contains(g));
        let mut files = Vec::new();
        for (_, _, kept, _) in crate::store::take_held(c.connection(), id)? {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&kept) else {
                continue;
            };
            if value["created"].as_bool().unwrap_or(false) {
                files.extend(value["path"].as_str().map(PathBuf::from));
            }
        }
        files.extend(crate::store::delete_conversation(
            c.connection(),
            &group_conversation(id),
        )?);
        files.sort();
        files.dedup();
        let mut only = Vec::new();
        for path in files {
            if !self.file_named(c.connection(), &path)? {
                only.push(path);
            }
        }
        Ok(only)
    }

    /// Whether anything still names the file at `path`: an attachment, a
    /// held message, or the history.
    pub(crate) fn file_named(
        &self,
        c: &forge_storage::rusqlite::Connection,
        path: &Path,
    ) -> Result<bool, RelayError> {
        let in_history = self.transfers.iter().any(|t| match &t.item {
            crate::record::SavedItem::File { file: Some(f), .. } => {
                Path::new(f) == path
                    || path
                        .file_name()
                        .is_some_and(|n| n == std::ffi::OsStr::new(f))
            }
            _ => false,
        });
        Ok(in_history || crate::store::file_in_use(c, path)?)
    }

    /// Takes the messages held for group `id` now that an update came:
    /// those from a member are added; the others wait on for a later
    /// update (one in between needn't name their sender) until they
    /// expire, or this device is out of the group. With `earlier`, an
    /// older update that came late: a sender it names counts too, for a
    /// message held before that sender went (or, for one this device
    /// never saw in the group, before it took the group).
    fn release_held(
        &mut self,
        c: &mut Conversations<'_>,
        id: &str,
        earlier: Option<&[GroupMember]>,
    ) -> Result<(), RelayError> {
        let held = crate::store::take_held(c.connection(), id)?;
        let now = now_ms();
        let mut dropped = Vec::new();
        for (sender, message, kept, at) in held {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&kept) else {
                continue;
            };
            // A held photo or file: its attachment, and where it was saved.
            let file = value
                .get("attachment")
                .and_then(|a| serde_json::from_value::<Attachment>(a.clone()).ok())
                .zip(value["path"].as_str().map(PathBuf::from));
            // Dropped unseen: what was saved for it goes too, if saving
            // it made the file (a file reused for it may be another's).
            let created = value["created"].as_bool().unwrap_or(false);
            let mut drop_file = |file: &Option<(Attachment, PathBuf)>| {
                if let Some((_, path)) = file.as_ref().filter(|_| created) {
                    dropped.push(path.clone());
                }
            };
            if now - at > HELD_FOR_MS {
                drop_file(&file);
                continue;
            }
            let Some(g) = self.group(id).filter(|g| !g.left) else {
                drop_file(&file);
                continue;
            };
            // A group saved before these were kept has no line: an older
            // update is trusted to explain the message.
            let went = match (g.removed_at.get(&sender), g.joined_at) {
                (Some(at), _) => *at,
                (None, 0) => i64::MAX,
                (None, joined) => joined,
            };
            let name = g.member(&sender).map(|m| m.name.clone()).or_else(|| {
                earlier
                    .filter(|_| at < went)
                    .and_then(|roster| roster.iter().find(|m| m.endpoint_id == sender))
                    .map(|m| m.name.clone())
            });
            let Some(name) = name else {
                let held = crate::store::hold_group_message(
                    c.connection(),
                    id,
                    &sender,
                    &message,
                    &kept,
                    at,
                    MOST_HELD,
                )?;
                if !held {
                    drop_file(&file);
                }
                continue;
            };
            let body = value["body"].as_str().unwrap_or_default();
            let body = match (&file, crate::model::clean_note(body)) {
                (_, Ok(body)) => body,
                (Some(_), Err(_)) => String::new(),
                (None, Err(_)) => continue,
            };
            let reply_to = value["reply_to"].as_str().map(String::from);
            let taken = Taken {
                id: message,
                body,
                reply_to,
                file,
                created,
            };
            self.add_group_message(c, id, &sender, &name, taken)?;
        }
        // Once all are settled: a file another attachment or held message
        // still names stays.
        for path in dropped {
            crate::code::remove_unclaimed(&path, || {
                crate::store::file_in_use(c.connection(), &path)
            })?;
        }
        Ok(())
    }

    /// The name this device shows for group member `m`, as Group Info
    /// does: "You" for itself, its own name for a trusted device here, else
    /// the name the admin gave it.
    fn shown_member(&self, m: &GroupMember, me: &str) -> String {
        if m.endpoint_id == me {
            return "You".into();
        }
        self.devices
            .get(&m.endpoint_id)
            .filter(|d| d.trust == SavedTrust::Trusted)
            .map(|d| d.shown_name().to_string())
            .unwrap_or_else(|| m.name.clone())
    }

    /// What changed from `before` to `after`, a change its admin made, as
    /// event lines ("Create added Tablet", "Phone left. Create is now the
    /// admin"): each with an id made from the version and what changed,
    /// so taking the same update twice adds nothing twice.
    pub(crate) fn group_events(
        &self,
        before: &SavedGroup,
        after: &SavedGroup,
        me: &str,
    ) -> Vec<(String, String)> {
        let name = |id: &str, roster: &SavedGroup| {
            roster
                .member(id)
                .map(|m| self.shown_member(m, me))
                .unwrap_or_else(|| "Someone".into())
        };
        let at = event_id(after);
        // Back in the group after being out of it: what changed meanwhile
        // wasn't seen here, so only the return is written.
        if before.left && !after.left {
            return vec![(
                format!("{at}added:{me}"),
                format!("{} added you", name(&after.admin, after)),
            )];
        }
        let by = name(&before.admin, before);
        let mut lines = Vec::new();
        // The admin leaving, handing the group on.
        let handed = after.admin != before.admin && after.member(&before.admin).is_none();
        if handed {
            let next = if after.admin == me {
                "You're now the admin".to_string()
            } else {
                format!("{} is now the admin", name(&after.admin, after))
            };
            lines.push((
                format!("{at}left:{}", before.admin),
                format!("{by} left. {next}"),
            ));
        }
        for m in &before.members {
            if after.member(&m.endpoint_id).is_some() || (handed && m.endpoint_id == before.admin) {
                continue;
            }
            let text = if m.endpoint_id == me {
                "You were removed".to_string()
            } else {
                format!("{by} removed {}", self.shown_member(m, me))
            };
            lines.push((format!("{at}removed:{}", m.endpoint_id), text));
        }
        for m in &after.members {
            if before.member(&m.endpoint_id).is_some() {
                continue;
            }
            let who = if m.endpoint_id == me {
                "you".to_string()
            } else {
                self.shown_member(m, me)
            };
            lines.push((
                format!("{at}added:{}", m.endpoint_id),
                format!("{by} added {who}"),
            ));
        }
        if after.name != before.name {
            lines.push((
                format!("{at}renamed"),
                format!("{by} renamed the group to {}", after.name),
            ));
        }
        lines
    }

    /// Adds a member's message to the group's conversation, by the
    /// sender's own name here when it is a trusted device; a photo or file
    /// with where it was saved.
    fn add_group_message(
        &self,
        c: &mut Conversations<'_>,
        group: &str,
        from: &str,
        member_name: &str,
        taken: Taken,
    ) -> Result<(), RelayError> {
        let author = self
            .devices
            .get(from)
            .filter(|d| d.trust == SavedTrust::Trusted)
            .map(|d| d.shown_name().to_string())
            .unwrap_or_else(|| member_name.to_string());
        let (attachments, path) = match taken.file {
            Some((attachment, path)) => (vec![attachment], Some(path)),
            None => (Vec::new(), None),
        };
        c.add_files(
            &group_conversation(group),
            Message {
                id: taken.id,
                author,
                author_id: from.to_string(),
                body: taken.body,
                reply_to: taken.reply_to,
                attachments,
                ..Message::default()
            },
            path.as_deref(),
        )?;
        Ok(())
    }

    /// Pending deliveries of group message `id` in group `group`: its
    /// text, or its photo or file.
    fn pending_group_message(&self, group: &str, id: &str) -> usize {
        self.deliveries
            .iter()
            .filter(|d| match &d.payload {
                Payload::GroupMessage {
                    group: g, id: m, ..
                }
                | Payload::GroupFile {
                    group: g, id: m, ..
                } => g == group && m == id,
                _ => false,
            })
            .count()
    }
}

impl Record {
    /// Whether a copy of version `version` of group `group` waits for
    /// `to` in the outbox (an older one doesn't count).
    fn pending_group_update(&self, group: &str, version: u64, to: &str) -> bool {
        self.deliveries.iter().any(|d| {
            d.to == to
                && matches!(&d.payload, Payload::GroupUpdate { group: g }
                    if g.id == group && g.version == version)
        })
    }

    /// The admin's copy of a group version ended for `to`: taken, or not
    /// (then the group goes to it again with the next message).
    pub(crate) fn group_update_ended(&mut self, sent: &SavedGroup, to: &str, taken: bool) {
        let Some(g) = self.group_mut(&sent.id) else {
            return;
        };
        if g.version != sent.version {
            // A newer version is on its way to everyone.
            return;
        }
        if taken {
            g.behind.retain(|m| m != to);
        } else if g.member(to).is_some() && !g.behind.iter().any(|m| m == to) {
            g.behind.push(to.to_string());
        }
    }
}

/// A member's message as this device takes it.
struct Taken {
    id: String,
    body: String,
    reply_to: Option<String>,
    /// A photo or file: its attachment, and where it was saved here.
    file: Option<(Attachment, PathBuf)>,
    /// Whether saving it here made that file (see [`GroupItem::File`]).
    created: bool,
}

/// Whether a message id from another device can be kept.
/// Whether a member's message id can be used: an event line's id
/// ([`EVENT_ID`]) can't, so a message can't take an event's place.
fn usable_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= crate::device_chat::MAX_ID_CHARS
        && !id.starts_with(EVENT_ID)
}

/// A group delivery ended: one member has the message (or won't). Once no
/// copy of it waits, the message shows `Sent` if any member has it, or
/// `Failed` (sending it again tries the rest). In the transaction that
/// ends the delivery, after it left the record.
pub(crate) fn group_delivery_ended(
    r: &Record,
    c: &mut Conversations<'_>,
    group: &str,
    id: &str,
    to: &str,
    delivered: bool,
) -> Result<(), RelayError> {
    if r.group(group).is_none() {
        // Deleted here meanwhile: nothing left to mark.
        return Ok(());
    }
    let conversation = group_conversation(group);
    if delivered {
        crate::store::set_group_delivered(c.connection(), &conversation, id, to)?;
    }
    if r.pending_group_message(group, id) > 0 {
        return Ok(());
    }
    let any = !crate::store::group_delivered(c.connection(), &conversation, id)?.is_empty();
    let status = if any {
        MessageStatus::Sent
    } else {
        MessageStatus::Failed
    };
    c.set_status(&conversation, id, status)
}

/// At open: a group message shown queued that no delivery holds failed,
/// as [`crate::outbox::settle_messages`] does for devices.
pub(crate) fn settle_group_messages(r: &Record, c: &mut Conversations<'_>) {
    for g in &r.groups {
        let conversation = group_conversation(&g.id);
        for m in c.queued(&conversation).unwrap_or_default() {
            if r.pending_group_message(&g.id, &m.id) == 0 {
                let _ = c.set_status(&conversation, &m.id, MessageStatus::Failed);
            }
        }
    }
}

/// A group, for the app and the `relay` command.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RelayGroup {
    pub id: String,
    /// Its conversation in Chats.
    pub conversation_id: String,
    pub name: String,
    pub admin: String,
    /// Whether this device is the admin: it may add, remove and rename.
    pub is_admin: bool,
    pub members: Vec<RelayGroupMember>,
    /// This device left or was removed: the conversation is read-only.
    pub left: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RelayGroupMember {
    pub endpoint_id: String,
    pub name: String,
    /// This device.
    pub is_me: bool,
    /// A trusted device here: messages go to it. A member this device
    /// hasn't paired with is skipped for now.
    pub trusted: bool,
}

/// How far one of our group messages has got.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct GroupDelivery {
    /// Members that have it.
    pub delivered: u32,
    /// Members it was for (everyone but this device).
    pub of: u32,
}

/// What waits on the first attempt of each copy of a group item.
type Firsts = Vec<oneshot::Receiver<Result<(), RelayError>>>;

/// The copies of a photo or file in a group, for
/// [`RelayCore::queue_group_copies`].
struct FileCopies {
    /// One delivery id for each member it may go to, each holding the
    /// content in the blob store by its tag.
    ids: Vec<[u8; 16]>,
    /// Where the file is on this device, for its conversation.
    path: Option<PathBuf>,
    /// Each member's copy: a `Payload::GroupFile`.
    payload: Payload,
}

impl RelayCore {
    /// This device's endpoint id.
    async fn me(&self) -> Result<String, RelayError> {
        Ok(self.node().await?.id().to_string())
    }

    fn group_info(&self, g: &SavedGroup, me: &str) -> RelayGroup {
        let record = self.record.get();
        RelayGroup {
            id: g.id.clone(),
            conversation_id: group_conversation(&g.id),
            name: g.name.clone(),
            admin: g.admin.clone(),
            is_admin: g.admin == me,
            members: g
                .members
                .iter()
                .map(|m| {
                    let is_me = m.endpoint_id == me;
                    let device = record
                        .devices
                        .get(&m.endpoint_id)
                        .filter(|d| d.trust == SavedTrust::Trusted);
                    RelayGroupMember {
                        endpoint_id: m.endpoint_id.clone(),
                        name: if is_me {
                            record.name.clone()
                        } else {
                            device
                                .map(|d| d.shown_name().to_string())
                                .unwrap_or_else(|| m.name.clone())
                        },
                        is_me,
                        trusted: device.is_some(),
                    }
                })
                .collect(),
            left: g.left,
        }
    }
}

/// Group chats for the app (step 3).
#[uniffi::export]
impl RelayCore {
    /// The groups this device is in or was in, in the order made.
    pub async fn groups(&self) -> Result<Vec<RelayGroup>, RelayError> {
        let me = self.me().await?;
        let groups = self.record.get().groups.clone();
        Ok(groups.iter().map(|g| self.group_info(g, &me)).collect())
    }

    pub async fn group(&self, id: String) -> Result<RelayGroup, RelayError> {
        let me = self.me().await?;
        let g = self
            .record
            .get()
            .group(&id)
            .cloned()
            .ok_or_else(|| no_group(&id))?;
        Ok(self.group_info(&g, &me))
    }

    /// Makes a group named `name` with this device as admin and the
    /// trusted devices `members`, and tells each of them.
    pub async fn create_group(
        &self,
        name: String,
        members: Vec<String>,
    ) -> Result<RelayGroup, RelayError> {
        let name = crate::model::clean_name(&name)?;
        let me = self.me().await?;
        let mut group = SavedGroup {
            id: hex(&new_id()),
            name,
            admin: me.clone(),
            members: vec![GroupMember {
                endpoint_id: me.clone(),
                name: self.identity().name,
            }],
            version: 1,
            left: false,
            left_by_me: false,
            joined_at: 0,
            removed_at: BTreeMap::new(),
            behind: Vec::new(),
            former_admins: Vec::new(),
            waiting: Vec::new(),
        };
        self.add_trusted(&mut group, &me, &members)?;
        if group.members.len() < 2 {
            return Err(RelayError::Declined {
                reason: "A group needs at least one other member".into(),
            });
        }
        let (saved, _) = self.change_group(group, Vec::new(), &me).await?;
        Ok(self.group_info(&saved, &me))
    }

    /// Adds the trusted devices `members` (admin only).
    pub async fn add_group_members(
        &self,
        id: String,
        members: Vec<String>,
    ) -> Result<RelayGroup, RelayError> {
        let (me, mut group) = self.as_admin(&id).await?;
        self.add_trusted(&mut group, &me, &members)?;
        group.version += 1;
        let (saved, _) = self.change_group(group, Vec::new(), &me).await?;
        Ok(self.group_info(&saved, &me))
    }

    /// Removes `member` (admin only): it is told, and sent nothing after.
    pub async fn remove_group_member(
        &self,
        id: String,
        member: String,
    ) -> Result<RelayGroup, RelayError> {
        let (me, mut group) = self.as_admin(&id).await?;
        if member == me {
            return Err(RelayError::Declined {
                reason: "The admin leaves with Leave Group".into(),
            });
        }
        let Some(removed) = group.member(&member).cloned() else {
            return Err(RelayError::Declined {
                reason: "That device isn't in the group".into(),
            });
        };
        group.members.retain(|m| m.endpoint_id != member);
        group.version += 1;
        let (saved, _) = self.change_group(group, vec![removed], &me).await?;
        Ok(self.group_info(&saved, &me))
    }

    /// Renames the group (admin only).
    pub async fn rename_group(&self, id: String, name: String) -> Result<RelayGroup, RelayError> {
        let (me, mut group) = self.as_admin(&id).await?;
        group.name = crate::model::clean_name(&name)?;
        group.version += 1;
        let (saved, _) = self.change_group(group, Vec::new(), &me).await?;
        Ok(self.group_info(&saved, &me))
    }

    /// Leaves the group: every other member is told, and this device
    /// sends and takes nothing more in it. Its conversation stays.
    pub async fn leave_group(&self, id: String) -> Result<(), RelayError> {
        // The admin leaving hands the group to the member after it in the
        // list (the longest in the group): one update, a version on, with
        // that member as admin and this device gone, so the group keeps
        // someone who can add, remove and rename.
        let me = self.me().await?;
        let mut tries = 0;
        loop {
            let (others, handed) = {
                let record = self.record.get();
                let g = record.group(&id).ok_or_else(|| no_group(&id))?;
                if g.left {
                    return Ok(());
                }
                (reachable_members(&record, g, &me), handed_over(g, &me))
            };
            let done = match handed {
                Some(group) => self.change_group(group, Vec::new(), &me).await.map(|_| ()),
                None => self.leave_plainly(&id, &me, others).await,
            };
            match done {
                // The group changed meanwhile (a member left, or a
                // handover made this device admin): decide again.
                Err(RelayError::Declined { reason })
                    if reason == CHANGED_MEANWHILE && tries < 3 =>
                {
                    tries += 1;
                }
                done => return done,
            }
        }
    }

    /// Deletes a group conversation this device has left or was removed
    /// from, as Messages deletes a conversation: the group, its messages,
    /// messages held for it, and the files only it used. Nothing is sent;
    /// a later item for it is dropped, so it doesn't come back. A group
    /// this device is still in is refused: leave it first.
    pub async fn delete_group(&self, id: String) -> Result<(), RelayError> {
        let group = id.clone();
        let files = self
            .rt
            .command("delete-group", move |state| {
                state.change_with(|r, c| r.delete_group(c, &group))
            })
            .await?;
        // Only files in Relay's own folders: the conversation's copies of
        // what it sent, and where received files are saved. A file the
        // person sent from elsewhere stays theirs.
        let kept = self
            .peer_logs
            .get(&group_conversation(&id))?
            .dir()
            .to_path_buf();
        let ours = [
            kept.clone(),
            self.inbox.clone(),
            self.code_dir.clone(),
            lock(&self.received_in).clone(),
        ];
        // A folder goes file by file, so a file in it that something
        // else names stays; so does what is left in the group's own folder.
        let mut left = Vec::new();
        let mut dirs = Vec::new();
        // Checked resolved, so a path that names one of these folders but
        // leads out of it (`..`, a link) is left alone; the path itself is
        // kept as saved, to match what still names it.
        let resolved: Vec<PathBuf> = ours
            .iter()
            .map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.clone()))
            .collect();
        for path in files {
            let Ok(real) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !ours.iter().any(|root| path.starts_with(root))
                || !resolved.iter().any(|root| real.starts_with(root))
            {
                continue;
            }
            if path.is_dir() {
                files_under(&path, &mut left);
                dirs.push(path);
            } else {
                left.push(path);
            }
        }
        files_under(&kept, &mut left);
        dirs.push(kept);
        // Named itself, or inside a folder something names.
        let record = self.record.get();
        let unnamed = self.peer_logs.store().read(|c| {
            // What is named, resolved too, so a folder named under another
            // spelling (`..`, a link) still counts.
            let mut named = crate::store::named_paths(c)?;
            named.extend(record.transfers.iter().filter_map(|t| match &t.item {
                crate::record::SavedItem::File { file: Some(f), .. }
                    if Path::new(f).is_absolute() =>
                {
                    Some(PathBuf::from(f))
                }
                _ => None,
            }));
            let resolved_named: std::collections::BTreeSet<PathBuf> = named
                .iter()
                .filter_map(|p| std::fs::canonicalize(p).ok())
                .collect();
            let mut unnamed = Vec::new();
            'files: for path in left {
                for at in path.ancestors() {
                    if !ours.iter().any(|root| at.starts_with(root)) {
                        break;
                    }
                    if record.file_named(c, at)?
                        || std::fs::canonicalize(at)
                            .is_ok_and(|real| resolved_named.contains(&real))
                    {
                        continue 'files;
                    }
                    // One of Relay's own folders: checked, and no further.
                    if ours.iter().any(|root| at == root.as_path()) {
                        break;
                    }
                }
                unnamed.push(path);
            }
            Ok::<_, RelayError>(unnamed)
        })?;
        drop(record);
        for path in unnamed {
            crate::device::remove_placed(&path);
        }
        for dir in dirs {
            remove_empty_dirs(&dir);
        }
        Ok(())
    }

    /// How many members have our message `message_id`.
    pub fn group_delivery(
        &self,
        id: String,
        message_id: String,
    ) -> Result<GroupDelivery, RelayError> {
        let record = self.record.get();
        let g = record.group(&id).ok_or_else(|| no_group(&id))?;
        let conversation = group_conversation(&id);
        let (delivered, sent) = self.peer_logs.store().read(|c| {
            Ok::<_, RelayError>((
                crate::store::group_delivered(c, &conversation, &message_id)?,
                crate::store::group_sent(c, &conversation, &message_id)?,
            ))
        })?;
        Ok(GroupDelivery {
            delivered: delivered.len() as u32,
            // Who it was for when sent; a message from before that was
            // saved counts the members now.
            of: sent.unwrap_or(g.members.len().saturating_sub(1) as u32),
        })
    }
}

impl RelayCore {
    /// The group's messages, oldest first.
    pub fn group_messages(&self, id: &str) -> Result<Vec<Message>, RelayError> {
        self.peer_logs.get(&group_conversation(id))?.since(None)
    }

    /// Sends `text` to the group and waits for the first attempt at each
    /// member: the message comes back `Sent` once one has it, or `Queued`.
    pub async fn send_group_message(&self, id: &str, text: String) -> Result<Message, RelayError> {
        let body = crate::model::clean_note(&text)?;
        let message = Message {
            id: hex(&new_id()),
            author: self.identity().name,
            author_id: ME.into(),
            body,
            ..Message::default()
        };
        let (queued, firsts) = self.queue_group_message(id, message).await?;
        for first in firsts {
            let _ = first.await;
        }
        Ok(self
            .peer_logs
            .get(&group_conversation(id))?
            .get(&queued.id)?
            .unwrap_or(queued))
    }

    /// Puts one of our messages in the queue of each member it hasn't
    /// reached, and returns it `Queued`. Sending a failed message again
    /// tries the members that don't have it; one already on its way comes
    /// back as it is.
    pub(crate) async fn queue_group_message(
        &self,
        id: &str,
        message: Message,
    ) -> Result<(Message, Firsts), RelayError> {
        let (message, firsts, _) = self.queue_group_copies(id, message, None).await?;
        Ok((message, firsts))
    }

    /// [`queue_group_message`](Self::queue_group_message) for a message
    /// with text, or with `file`: a photo or file whose copies use the
    /// delivery ids it brings (each already holding the content by its
    /// tag). Returns the ids that weren't used, whose tags can go.
    async fn queue_group_copies(
        &self,
        id: &str,
        message: Message,
        file: Option<FileCopies>,
    ) -> Result<(Message, Firsts, Vec<[u8; 16]>), RelayError> {
        let me = self.me().await?;
        let group = id.to_string();
        let conversation = group_conversation(id);
        let waiters = Arc::clone(&self.outbox.waiters);
        let (message, firsts, to_wake, unused) = self
            .rt
            .command("queue-group-message", move |state| {
                state.change_with(|r, c| {
                    // Chosen in the same change that queues the copies, so a
                    // member removed meanwhile gets none.
                    let g = r.group(&group).ok_or_else(|| no_group(&group))?;
                    if g.left {
                        return Err(RelayError::Declined {
                            reason: "You're no longer in this group".into(),
                        });
                    }
                    let recipients = reachable_members(r, g, &me);
                    if recipients.is_empty() {
                        return Err(RelayError::Declined {
                            reason: "No one in this group is a trusted device here yet".into(),
                        });
                    }
                    // The admin sends the group again, ahead of the
                    // message, to a member whose copy of it ended untaken.
                    if g.admin == me {
                        let g = g.clone();
                        for to in recipients.iter().filter(|to| g.behind.contains(to)) {
                            if r.pending_group_update(&g.id, g.version, to) {
                                continue;
                            }
                            r.queue_message(
                                &new_id(),
                                to,
                                Payload::GroupUpdate { group: g.shared() },
                                now_ms(),
                            );
                        }
                    }
                    let (mut ids, path, file_payload) = match file {
                        Some(f) => (f.ids, f.path, Some(f.payload)),
                        None => (Vec::new(), None, None),
                    };
                    let message = match c.get(&conversation, &message.id)? {
                        Some(found) if found.status == MessageStatus::Failed => {
                            c.set_status(&conversation, &found.id, MessageStatus::Queued)?;
                            c.get(&conversation, &found.id)?.unwrap_or(found)
                        }
                        Some(found) => return Ok((found, Vec::new(), Vec::new(), ids)),
                        None => c.add_files(
                            &conversation,
                            Message {
                                status: MessageStatus::Queued,
                                ..message
                            },
                            path.as_deref(),
                        )?,
                    };
                    // A photo or file goes only to the members it has a
                    // delivery id (and so a tag) for: all of them, unless
                    // members were added since its content was stored.
                    let recipients: Vec<String> = match &file_payload {
                        Some(_) => recipients.into_iter().take(ids.len()).collect(),
                        None => recipients,
                    };
                    // Who it is for: the members that have it already
                    // and those it goes to now. Its "of N" stays the same
                    // when members change later; a retry recounts it.
                    let have =
                        crate::store::group_delivered(c.connection(), &conversation, &message.id)?;
                    let of = have.len() + recipients.iter().filter(|to| !have.contains(to)).count();
                    crate::store::set_group_sent(
                        c.connection(),
                        &conversation,
                        &message.id,
                        of as u32,
                    )?;
                    let mut firsts = Vec::new();
                    let mut woken = Vec::new();
                    for to in recipients.iter().filter(|to| !have.contains(to)) {
                        let (delivery, payload) = match &file_payload {
                            Some(payload) => match ids.pop() {
                                Some(delivery) => (delivery, payload.clone()),
                                None => break,
                            },
                            None => (
                                new_id(),
                                Payload::GroupMessage {
                                    group: group.clone(),
                                    id: message.id.clone(),
                                    body: message.body.clone(),
                                    reply_to: message.reply_to.clone(),
                                },
                            ),
                        };
                        r.queue_message(&delivery, to, payload, now_ms());
                        let (tx, rx) = oneshot::channel();
                        lock(&waiters).entry(hex(&delivery)).or_default().push(tx);
                        firsts.push(rx);
                        woken.push(to.clone());
                    }
                    if woken.is_empty() {
                        // Everyone has it already.
                        c.set_status(&conversation, &message.id, MessageStatus::Sent)?;
                    }
                    Ok((message, firsts, woken, ids))
                })
            })
            .await?;
        for to in &to_wake {
            self.wake(to);
        }
        Ok((message, firsts, unused))
    }

    /// Sends the file or folder at `path` to the group as a message with
    /// one attachment, and waits for the first attempt at each member:
    /// the message comes back `Sent` once one has it, or `Queued`.
    pub async fn send_group_file(&self, id: &str, path: String) -> Result<Message, RelayError> {
        let (queued, firsts) = self
            .queue_group_file(id, Path::new(&path), &AtomicBool::new(false))
            .await?;
        for first in firsts {
            let _ = first.await;
        }
        Ok(self
            .peer_logs
            .get(&group_conversation(id))?
            .get(&queued.id)?
            .unwrap_or(queued))
    }

    /// Puts a photo or file (or a folder, as one item) in the queue of each
    /// member, as a message with one attachment whose id is the BLAKE3
    /// hash of its content. The content is copied into the blob store
    /// once, and each copy holds it by its own tag until that copy ends,
    /// as a send to one trusted device does. `queued` is set once the
    /// message is in the conversation.
    pub(crate) async fn queue_group_file(
        &self,
        id: &str,
        path: &Path,
        queued: &AtomicBool,
    ) -> Result<(Message, Firsts), RelayError> {
        if !path.is_file() && !path.is_dir() {
            return Err(RelayError::File {
                reason: format!("there is no file or folder at {}", path.display()),
            });
        }
        // Refused before anything is copied: the same checks the copies
        // are queued under.
        let me = self.me().await?;
        let members = {
            let record = self.record.get();
            let g = record.group(id).ok_or_else(|| no_group(id))?;
            if g.left {
                return Err(RelayError::Declined {
                    reason: "You're no longer in this group".into(),
                });
            }
            if reachable_members(&record, g, &me).is_empty() {
                return Err(RelayError::Declined {
                    reason: "No one in this group is a trusted device here yet".into(),
                });
            }
            g.members.len()
        };
        let paths = vec![path.to_path_buf()];
        let name = crate::code_send::send_name(&paths);
        let size = crate::code_send::items_in(&paths)
            .map(|f| f.iter().map(|(_, _, n)| n).sum())
            .unwrap_or(0);
        // One delivery id, and so one tag, for each member it may go to.
        let ids: Vec<[u8; 16]> = (0..members).map(|_| new_id()).collect();
        let node = self.node().await?;
        let tagged = ids.clone();
        let offer = crate::code::TOKIO
            .spawn(async move {
                let (offer, _tags) = crate::code_send::prepare(&paths, name, &node, true).await?;
                let content = if offer.collection {
                    iroh_blobs::HashAndFormat::hash_seq(offer.hash)
                } else {
                    iroh_blobs::HashAndFormat::raw(offer.hash)
                };
                for id in &tagged {
                    node.store
                        .tags()
                        .set(crate::outbox::tag_name(&hex(id)), content)
                        .await
                        .map_err(crate::node::file_error)?;
                }
                Ok::<_, RelayError>(offer)
            })
            .await
            .unwrap_or_else(|e| Err(crate::code::connection(e)));
        let offer = match offer {
            Ok(offer) => offer,
            Err(err) => {
                self.let_go_tags(&ids).await;
                return Err(err);
            }
        };
        let attachment = crate::device_chat::files_attachment(
            &hex(offer.hash.as_bytes()),
            offer.collection,
            &offer.name,
            size,
        );
        let conversation = group_conversation(id);
        // A copy kept with the conversation, so it still opens here once
        // the picked file is gone; a larger one opens where it is. Either
        // only while its bytes are what the attachment id names.
        let kept = self
            .peer_logs
            .get(&conversation)
            .ok()
            .and_then(|log| log.sent_copy(path, &attachment.id));
        let message = Message {
            id: hex(&new_id()),
            author: self.identity().name,
            author_id: ME.into(),
            attachments: vec![attachment],
            ..Message::default()
        };
        let copies = FileCopies {
            ids: ids.clone(),
            path: kept,
            payload: Payload::group_file(id, &message.id, &offer),
        };
        match self.queue_group_copies(id, message, Some(copies)).await {
            Ok((message, firsts, unused)) => {
                queued.store(true, std::sync::atomic::Ordering::SeqCst);
                self.let_go_tags(&unused).await;
                Ok((message, firsts))
            }
            Err(err) => {
                self.let_go_tags(&ids).await;
                Err(err)
            }
        }
    }

    /// Lets go of the tags of delivery ids that weren't used (a group
    /// file's copies, or a retried file's).
    pub(crate) async fn let_go_tags(&self, ids: &[[u8; 16]]) {
        if ids.is_empty() {
            return;
        }
        let names: Vec<String> = ids
            .iter()
            .map(|id| crate::outbox::tag_name(&hex(id)))
            .collect();
        let node = Arc::clone(&self.node);
        let _ = crate::code::TOKIO
            .spawn(async move {
                if let Ok(node) = node.get().await {
                    for name in names {
                        if let Err(err) = node.store.tags().delete(name).await {
                            log::warn!("relay couldn't let go of a file's copy: {err}");
                        }
                    }
                }
            })
            .await;
    }

    /// Sends our photo or file `message_id` in group `id` again after it
    /// failed, to the members that don't have it, as a failed text
    /// message is sent again ([`queue_group_message`](Self::queue_group_message)):
    /// its content back in the blob store
    /// ([`restore_attachment`](RelayCore::restore_attachment)), one tag
    /// for each copy. A member keeps it once, by its message id. One that
    /// isn't Failed comes back as it is.
    pub(crate) async fn retry_group_files(
        &self,
        id: &str,
        message_id: &str,
    ) -> Result<Message, RelayError> {
        let conversation = group_conversation(id);
        let message = self
            .peer_logs
            .get(&conversation)?
            .get(message_id)?
            .ok_or_else(|| RelayError::File {
                reason: "that message is no longer here".into(),
            })?;
        let ([attachment], true) = (message.attachments.as_slice(), message.author_id == ME) else {
            return Err(RelayError::File {
                reason: "only our own files can be sent again".into(),
            });
        };
        let attachment = attachment.clone();
        if message.status != MessageStatus::Failed {
            return Ok(message);
        }
        let members = self
            .record
            .get()
            .group(id)
            .ok_or_else(|| no_group(id))?
            .members
            .len();
        let ids: Vec<[u8; 16]> = (0..members).map(|_| new_id()).collect();
        let offer = self
            .restore_attachment(&conversation, &attachment, &ids)
            .await?;
        let copies = FileCopies {
            ids: ids.clone(),
            path: None,
            payload: Payload::group_file(id, message_id, &offer),
        };
        match self.queue_group_copies(id, message, Some(copies)).await {
            Ok((message, _, unused)) => {
                self.let_go_tags(&unused).await;
                Ok(message)
            }
            Err(err) => {
                self.let_go_tags(&ids).await;
                Err(err)
            }
        }
    }

    /// The group `id` and this device's endpoint id, when this device is
    /// its admin and still in it.
    async fn as_admin(&self, id: &str) -> Result<(String, SavedGroup), RelayError> {
        let me = self.me().await?;
        let g = self
            .record
            .get()
            .group(id)
            .cloned()
            .ok_or_else(|| no_group(id))?;
        if g.admin != me || g.left {
            return Err(RelayError::Declined {
                reason: "Only the group's admin changes it".into(),
            });
        }
        Ok((me, g))
    }

    /// Adds each trusted device in `members` that isn't in `group` yet.
    fn add_trusted(
        &self,
        group: &mut SavedGroup,
        me: &str,
        members: &[String],
    ) -> Result<(), RelayError> {
        let record = self.record.get();
        for id in members {
            if id == me || group.member(id).is_some() {
                continue;
            }
            let device = record
                .devices
                .get(id)
                .filter(|d| d.trust == SavedTrust::Trusted)
                .ok_or_else(|| RelayError::UnknownPeer { id: id.clone() })?;
            if group.members.len() >= MAX_MEMBERS {
                return Err(RelayError::Declined {
                    reason: format!("A group has at most {MAX_MEMBERS} members"),
                });
            }
            group.members.push(GroupMember {
                endpoint_id: id.clone(),
                name: device.shown_name().to_string(),
            });
        }
        Ok(())
    }

    /// Leaves group `id` as a member that isn't its admin: every other
    /// member is told. Refused (changed meanwhile) if this device has
    /// become admin since it read the group, so it hands over instead.
    async fn leave_plainly(
        &self,
        id: &str,
        me: &str,
        others: Vec<String>,
    ) -> Result<(), RelayError> {
        let group = id.to_string();
        let me = me.to_string();
        self.rt
            .command("leave-group", move |state| {
                state.change_with(|r, c| {
                    if let Some(g) = r.group_mut(&group) {
                        if g.admin == me && !g.left && g.others(&me).next().is_some() {
                            return Err(RelayError::Declined {
                                reason: CHANGED_MEANWHILE.into(),
                            });
                        }
                        let line = (!g.left)
                            .then(|| (format!("{}left:{me}", event_id(g)), "You left".into()));
                        g.left = true;
                        g.left_by_me = true;
                        add_group_events(c, &group, line.into_iter().collect())?;
                    }
                    for to in &others {
                        r.queue_message(
                            &new_id(),
                            to,
                            Payload::GroupLeave {
                                group: group.clone(),
                            },
                            now_ms(),
                        );
                    }
                    Ok(others)
                })
            })
            .await?
            .iter()
            .for_each(|to| self.wake(to));
        Ok(())
    }

    /// Saves `group` as changed by this device (its admin) and queues it
    /// for every member, and for `removed`, who learn they're out.
    async fn change_group(
        &self,
        group: SavedGroup,
        removed: Vec<GroupMember>,
        me: &str,
    ) -> Result<(SavedGroup, Firsts), RelayError> {
        let mut to: Vec<String> = {
            let record = self.record.get();
            reachable_members(&record, &group, me)
        };
        to.extend(removed.into_iter().map(|m| m.endpoint_id));
        let waiters = Arc::clone(&self.outbox.waiters);
        let saved = group.clone();
        let me = me.to_string();
        let (saved, firsts, to) = self
            .rt
            .command("change-group", move |state| {
                state.change_with(|r, c| {
                    let deleted = r.deleted_groups.contains(&saved.id);
                    // What this change does, as lines in the conversation
                    // (none for a new group).
                    let events = r
                        .group(&saved.id)
                        .map(|before| r.group_events(before, &saved, &me))
                        .unwrap_or_default();
                    match r.group_mut(&saved.id) {
                        // Made from the group as it was read: another
                        // change since then would be lost, so this one is
                        // refused instead.
                        // A handover is made from the members as read: one
                        // leaving since (which keeps the version) would
                        // otherwise be made admin.
                        Some(g)
                            if g.version + 1 != saved.version
                                || g.left
                                || (saved.admin != me && !same_others(g, &saved, &me)) =>
                        {
                            return Err(RelayError::Declined {
                                reason: CHANGED_MEANWHILE.into(),
                            });
                        }
                        // A new version goes to every member: none is
                        // behind on it yet.
                        Some(g) => {
                            *g = SavedGroup {
                                behind: Vec::new(),
                                former_admins: std::mem::take(&mut g.former_admins),
                                ..saved.clone()
                            }
                        }
                        // Deleted here meanwhile: it stays deleted.
                        None if deleted => {
                            return Err(RelayError::Declined {
                                reason: "The group was deleted meanwhile".into(),
                            });
                        }
                        None => r.groups.push(SavedGroup {
                            behind: Vec::new(),
                            ..saved.clone()
                        }),
                    }
                    add_group_events(c, &saved.id, events)?;
                    let mut firsts = Vec::new();
                    for member in &to {
                        let delivery = new_id();
                        r.queue_message(
                            &delivery,
                            member,
                            Payload::GroupUpdate {
                                group: saved.shared(),
                            },
                            now_ms(),
                        );
                        let (tx, rx) = oneshot::channel();
                        lock(&waiters).entry(hex(&delivery)).or_default().push(tx);
                        firsts.push(rx);
                    }
                    Ok((saved, firsts, to))
                })
            })
            .await?;
        for member in &to {
            self.wake(member);
        }
        Ok((saved, firsts))
    }

    /// The `ChatRepo` of group `id`'s conversation.
    pub(crate) fn group_repo(self: &Arc<Self>, id: &str) -> Result<GroupRepo, RelayError> {
        Ok(GroupRepo {
            relay: Arc::downgrade(self),
            id: id.to_string(),
            log: self.peer_logs.get(&group_conversation(id))?,
        })
    }
}

/// The files under `dir`, at any depth.
fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => files_under(&path, out),
            Ok(_) => out.push(path),
            Err(_) => {}
        }
    }
}

/// The group as its admin `me` leaves it: the next member is admin, `me`
/// is gone, one version on, and here it is left. `None` when `me` isn't
/// the admin, or is its only member.
fn handed_over(g: &SavedGroup, me: &str) -> Option<SavedGroup> {
    if g.admin != me {
        return None;
    }
    let next = g.others(me).next()?.endpoint_id.clone();
    let mut group = g.clone();
    group.members.retain(|m| m.endpoint_id != me);
    group.admin = next;
    group.version += 1;
    group.left = true;
    group.left_by_me = true;
    Some(group)
}

/// Keeps `update` from `from` waiting for a handover, at most
/// `MOST_WAITING`. An update is the whole group, so skipping one in
/// between loses nothing, except a handover, which the chain needs: when
/// full, the lowest ordinary update goes first, then the lowest handover.
fn wait_for_handover(waiting: &mut Vec<(String, SavedGroup)>, from: &str, update: SavedGroup) {
    if waiting
        .iter()
        .any(|(f, u)| f == from && u.id == update.id && u.version == update.version)
    {
        return;
    }
    waiting.push((from.to_string(), update));
    if waiting.len() > MOST_WAITING {
        if let Some(lowest) = waiting
            .iter()
            .enumerate()
            .min_by_key(|(_, (f, u))| (u.admin != *f, u.version))
            .map(|(i, _)| i)
        {
            waiting.remove(lowest);
        }
    }
}

/// Removes `dir` and the folders under it that are empty, deepest first;
/// a folder that still holds a file stays.
fn remove_empty_dirs(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty_dirs(&entry.path());
        }
    }
    // Fails, as it should, on a folder that isn't empty.
    let _ = std::fs::remove_dir(dir);
}

/// Whether `stored` has the same members as `saved`, but for `me`.
fn same_others(stored: &SavedGroup, saved: &SavedGroup, me: &str) -> bool {
    stored
        .others(me)
        .map(|m| &m.endpoint_id)
        .eq(saved.others(me).map(|m| &m.endpoint_id))
}

/// The start of the ids of the event lines for `g` at its version.
fn event_id(g: &SavedGroup) -> String {
    format!("{EVENT_ID}{}:", g.version)
}

/// Adds event lines `(id, text)` to group `group`'s conversation: local
/// only, never sent, never unread ([`EVENT_AUTHOR_ID`]). A line already
/// there (by id) isn't added again.
pub(crate) fn add_group_events(
    c: &mut Conversations<'_>,
    group: &str,
    lines: Vec<(String, String)>,
) -> Result<(), RelayError> {
    for (id, body) in lines {
        c.add(
            &group_conversation(group),
            Message {
                id,
                author_id: EVENT_AUTHOR_ID.into(),
                body,
                ..Message::default()
            },
        )?;
    }
    Ok(())
}

fn no_group(id: &str) -> RelayError {
    RelayError::Declined {
        reason: format!("No group {id} on this device"),
    }
}

/// Group item `payload` as it goes on `relay/device/1`.
pub(crate) fn outgoing(payload: &Payload) -> Option<crate::device::DeviceMsg> {
    use crate::device::DeviceMsg;
    let group_bytes =
        |g: &str| -> [u8; 16] { unhex(g).and_then(|b| b.try_into().ok()).unwrap_or([0; 16]) };
    Some(match payload {
        Payload::GroupMessage {
            group,
            id,
            body,
            reply_to,
        } => DeviceMsg::GroupMessage {
            group: group_bytes(group),
            id: id.clone(),
            body: body.clone(),
            reply_to: reply_to.clone(),
        },
        Payload::GroupUpdate { group } => DeviceMsg::GroupUpdate {
            group: group_bytes(&group.id),
            version: group.version,
            name: group.name.clone(),
            admin: group.admin.clone(),
            members: group
                .members
                .iter()
                .map(|m| (m.endpoint_id.clone(), m.name.clone()))
                .collect(),
        },
        Payload::GroupLeave { group } => DeviceMsg::GroupLeave {
            group: group_bytes(group),
        },
        Payload::GroupFile {
            group,
            id,
            hash,
            collection,
            name,
            size,
            ..
        } => DeviceMsg::GroupFile {
            group: group_bytes(group),
            id: id.clone(),
            hash: unhex(hash)?.try_into().ok()?,
            collection: *collection,
            name: name.clone(),
            size: *size,
        },
        _ => return None,
    })
}

/// The group item a message on `relay/device/1` carries, if it is one.
pub(crate) fn incoming(msg: crate::device::DeviceMsg) -> Option<GroupItem> {
    use crate::device::DeviceMsg;
    Some(match msg {
        DeviceMsg::GroupMessage {
            group,
            id,
            body,
            reply_to,
        } => GroupItem::Message {
            group: hex(&group),
            message: PeerMessage { id, body, reply_to },
        },
        DeviceMsg::GroupUpdate {
            group,
            version,
            name,
            admin,
            members,
        } => GroupItem::Update(SavedGroup {
            id: hex(&group),
            name,
            admin,
            members: members
                .into_iter()
                .take(MAX_MEMBERS + 1)
                .map(|(endpoint_id, name)| GroupMember { endpoint_id, name })
                .collect(),
            version,
            left: false,
            left_by_me: false,
            joined_at: 0,
            removed_at: BTreeMap::new(),
            behind: Vec::new(),
            former_admins: Vec::new(),
            waiting: Vec::new(),
        }),
        DeviceMsg::GroupLeave { group } => GroupItem::Leave { group: hex(&group) },
        _ => return None,
    })
}

/// The `ChatRepo` of one group's conversation.
pub struct GroupRepo {
    relay: Weak<RelayCore>,
    id: String,
    log: PeerLog,
}

impl GroupRepo {
    fn relay(&self) -> Result<Arc<RelayCore>, ChatError> {
        self.relay.upgrade().ok_or(ChatError::ShutDown)
    }

    fn check(&self, conversation_id: &str) -> Result<(), ChatError> {
        if conversation_group(conversation_id) == Some(self.id.as_str()) {
            Ok(())
        } else {
            Err(ChatError::NotFound {
                conversation_id: conversation_id.into(),
            })
        }
    }
}

impl ChatRepo for GroupRepo {
    fn list_conversations(&self) -> Result<Vec<RemoteConversation>, ChatError> {
        let relay = self.relay()?;
        let title = relay
            .record
            .get()
            .group(&self.id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| "Group".into());
        let last = self.log.last().map_err(chat_error)?;
        Ok(vec![RemoteConversation {
            id: group_conversation(&self.id),
            title,
            last_message_at: last.as_ref().map(|m| m.sent_at),
            last_message: last,
            read_up_to: None,
            others_read_up_to: None,
        }])
    }

    fn load_messages(
        &self,
        conversation_id: &str,
        since: Option<i64>,
    ) -> Result<Vec<Message>, ChatError> {
        self.check(conversation_id)?;
        self.log.since(since).map_err(chat_error)
    }

    fn post_message(&self, message: &OutgoingMessage) -> Result<Message, ChatError> {
        self.check(&message.conversation_id)?;
        if !message.attachments.is_empty() {
            return Err(ChatError::UnsupportedOnHost {
                detail: "photos and files go to a group through Relay's send_files".into(),
            });
        }
        let relay = self.relay()?;
        let queued = forge_runtime::block_on(relay.queue_group_message(
            &self.id,
            Message {
                id: message.id.clone(),
                author: message.author.clone(),
                author_id: message.author_id.clone(),
                body: message.body.clone(),
                reply_to: message.reply_to.clone(),
                ..Message::default()
            },
        ))
        .map_err(chat_error)?;
        Ok(queued.0)
    }

    fn open_stream(
        &self,
        conversation_id: &str,
        cancel: &CancelHandle,
    ) -> Result<Box<dyn RemoteStream>, ChatError> {
        self.check(conversation_id)?;
        self.log.stream(cancel)
    }

    fn download_attachment(
        &self,
        _id: &str,
        _destination: &std::path::Path,
    ) -> Result<(), ChatError> {
        Err(ChatError::InvalidInput {
            reason: "the file is no longer on this device".into(),
        })
    }
}

/// The members other than `me` that items go to: trusted devices here,
/// and members introduced by the admin (group contacts).
fn reachable_members(record: &Record, g: &SavedGroup, me: &str) -> Vec<String> {
    g.others(me)
        .filter(|m| {
            record
                .devices
                .get(&m.endpoint_id)
                .is_some_and(|d| d.trust == SavedTrust::Trusted)
                || record.is_group_contact(&m.endpoint_id)
        })
        .map(|m| m.endpoint_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record that has paired with "a", the admin in these tests.
    fn paired_with_admin() -> Record {
        let mut r = Record::default();
        r.devices.trust("a", "A", 1);
        r
    }

    fn group(admin: &str, members: &[&str], version: u64) -> SavedGroup {
        SavedGroup {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "Family".into(),
            admin: admin.into(),
            members: members
                .iter()
                .map(|m| GroupMember {
                    endpoint_id: m.to_string(),
                    name: m.to_string(),
                })
                .collect(),
            version,
            left: false,
            left_by_me: false,
            joined_at: 0,
            removed_at: BTreeMap::new(),
            behind: Vec::new(),
            former_admins: Vec::new(),
            waiting: Vec::new(),
        }
    }

    impl SavedGroup {
        fn renamed(mut self, name: &str) -> Self {
            self.name = name.into();
            self
        }
    }

    /// The messages members wrote in group `id`'s conversation, without
    /// its event lines.
    fn said(c: &forge_storage::rusqlite::Connection, id: &str) -> Result<Vec<Message>, RelayError> {
        let all = crate::store::since(c, &group_conversation(id), None)?;
        Ok(all.into_iter().filter(|m| !m.is_event()).collect())
    }

    /// The event lines in group `id`'s conversation, oldest first.
    fn events(store: &crate::store::Store, id: &str) -> Vec<String> {
        store
            .read(|c| crate::store::since(c, &group_conversation(id), None))
            .unwrap()
            .into_iter()
            .filter(|m| m.is_event())
            .map(|m| m.body)
            .collect()
    }

    fn take(r: &mut Record, me: &str, from: &str, item: GroupItem) -> Result<(), RelayError> {
        let store = crate::store::Store::in_memory();
        store.write(|c| {
            let mut conversations = Conversations::new(c);
            r.take_group_item(&mut conversations, me, from, item)
        })
    }

    #[test]
    fn only_the_admin_changes_a_group_and_only_forward() {
        let mut r = paired_with_admin();
        // Not from its admin: refused.
        assert!(take(
            &mut r,
            "me",
            "b",
            GroupItem::Update(group("a", &["a", "b", "me"], 1))
        )
        .is_err());
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b", "me"], 1)),
        )
        .unwrap();
        assert_eq!(r.groups.len(), 1);
        // An older version is a retry: nothing changes.
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "me"], 1)),
        )
        .unwrap();
        assert_eq!(r.groups[0].members.len(), 3);
        // Another member claiming to be admin of the same group: not
        // taken (it only waits, in case a handover to it is on its way).
        take(
            &mut r,
            "me",
            "b",
            GroupItem::Update(group("b", &["b", "me"], 5)),
        )
        .unwrap();
        assert_eq!((r.groups[0].admin.as_str(), r.groups[0].version), ("a", 1));
        // Removed: kept, marked left.
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b"], 2)),
        )
        .unwrap();
        assert!(r.groups[0].left);
    }

    #[test]
    fn an_admin_leaving_hands_the_group_to_the_next_member() {
        let g = group("a", &["a", "b", "me"], 3);
        // Only the admin hands over; a lone admin just leaves.
        assert!(handed_over(&g, "b").is_none());
        assert!(handed_over(&group("a", &["a"], 1), "a").is_none());
        let handed = handed_over(&g, "a").unwrap();
        assert_eq!(handed.admin, "b");
        assert_eq!(handed.version, 4);
        assert!(handed.member("a").is_none());
        assert!(handed.left && handed.left_by_me);
        assert!(!handed.shared().left);

        let mut r = paired_with_admin();
        take(&mut r, "me", "a", GroupItem::Update(g)).unwrap();
        // The update comes from the old admin, naming the new one.
        take(&mut r, "me", "a", GroupItem::Update(handed.shared())).unwrap();
        assert_eq!(r.groups[0].admin, "b");
        assert!(!r.groups[0].left);
        assert!(r.groups[0].removed_at.contains_key("a"));
        // From now on the new admin changes it, and the old one can't.
        assert!(take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b", "me"], 5))
        )
        .is_err());
        take(
            &mut r,
            "me",
            "b",
            GroupItem::Update(group("b", &["b", "me"], 5).renamed("Home")),
        )
        .unwrap();
        assert_eq!(r.groups[0].name, "Home");
    }

    #[test]
    fn a_new_group_comes_only_from_the_admin_it_names() {
        let mut r = paired_with_admin();
        r.devices.trust("b", "B", 1);
        // From a paired device naming another as admin: not taken. It may
        // be a handover that came before the group, so it waits for it.
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("b", &["b", "me"], 2)),
        )
        .unwrap();
        assert!(r.groups.is_empty());
        assert_eq!(r.early_updates.len(), 1);
        // From a device not paired here: refused.
        assert!(take(
            &mut r,
            "me",
            "x",
            GroupItem::Update(group("b", &["b", "me"], 2))
        )
        .is_err());
        assert_eq!(r.early_updates.len(), 1);
    }

    #[test]
    fn a_handover_that_comes_before_its_group_is_taken_with_it() {
        let mut r = paired_with_admin();
        // a hands to b (v2) before a's group (v1) arrives.
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("b", &["b", "me"], 2)),
        )
        .unwrap();
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b", "me"], 1)),
        )
        .unwrap();
        let g = &r.groups[0];
        assert_eq!((g.admin.as_str(), g.version), ("b", 2));
        assert!(g.waiting.is_empty() && r.early_updates.is_empty());
    }

    #[test]
    fn a_member_handed_out_of_a_group_can_be_added_back() {
        // This device was admin, and handed the group to b.
        let mut r = Record::default();
        r.devices.trust("b", "B", 1);
        let handed = handed_over(&group("me", &["me", "b"], 1), "me").unwrap();
        r.groups.push(handed);
        // b adds it back later: it's a member again.
        take(
            &mut r,
            "me",
            "b",
            GroupItem::Update(group("b", &["b", "me"], 3)),
        )
        .unwrap();
        let g = &r.groups[0];
        assert_eq!(g.version, 3);
        assert!(!g.left && !g.left_by_me);
    }

    #[test]
    fn a_handover_that_crosses_a_delete_is_still_handed_on() {
        // This device left and deleted the group; a's handover to it
        // crossed that. It is passed on to c (unpaired, routed by the
        // handover itself), and the group stays deleted.
        let mut r = paired_with_admin();
        let id = group("a", &[], 1).id;
        r.deleted_groups.push(id.clone());
        r.deleted_group_admins.insert(id.clone(), "a".into());
        // From a paired device that wasn't its admin: nothing passed on.
        r.devices.trust("x", "X", 1);
        take(
            &mut r,
            "me",
            "x",
            GroupItem::Update(group("me", &["me", "x", "c"], 100)),
        )
        .unwrap();
        assert!(r.deliveries.is_empty());
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("me", &["me", "c"], 2)),
        )
        .unwrap();
        assert!(r.groups.is_empty());
        let sent: Vec<_> = r
            .deliveries
            .iter()
            .filter_map(|d| match &d.payload {
                Payload::GroupUpdate { group } => Some((d.to.clone(), group.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(sent.len(), 1);
        let (to, handed) = &sent[0];
        assert_eq!(
            (to.as_str(), handed.admin.as_str(), handed.version),
            ("c", "c", 3)
        );
        let payload = Payload::GroupUpdate {
            group: handed.clone(),
        };
        assert!(r.group_recipient(&payload, "c").is_some());
        // Not to a device the handover doesn't name.
        assert!(r.group_recipient(&payload, "x").is_none());
        // A rename (not a handover) is dropped as before.
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "c"], 4).renamed("New")),
        )
        .unwrap();
        assert_eq!(r.deliveries.len(), 1);
    }

    #[test]
    fn a_member_who_left_before_its_handover_arrived_hands_on() {
        // This device left plainly; a's handover to it crossed that.
        let mut r = paired_with_admin();
        r.devices.trust("c", "C", 1);
        let mut g = group("a", &["a", "me", "c"], 1);
        g.left = true;
        g.left_by_me = true;
        r.groups.push(g);
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("me", &["me", "c"], 2)),
        )
        .unwrap();
        let g = &r.groups[0];
        assert_eq!((g.admin.as_str(), g.version), ("c", 3));
        assert!(g.left && g.member("me").is_none());
        let sent: Vec<_> = r
            .deliveries
            .iter()
            .filter_map(|d| match &d.payload {
                Payload::GroupUpdate { group } => Some((d.to.as_str(), group.version)),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [("c", 3)]);

        // At c: the handover came, then this device's Leave. It stays
        // listed, as admin, until its own handover comes.
        let mut c = paired_with_admin();
        c.devices.trust("me", "Me", 1);
        take(
            &mut c,
            "c",
            "a",
            GroupItem::Update(group("a", &["a", "me", "c"], 1)),
        )
        .unwrap();
        take(
            &mut c,
            "c",
            "a",
            GroupItem::Update(group("me", &["me", "c"], 2)),
        )
        .unwrap();
        let id = c.groups[0].id.clone();
        take(&mut c, "c", "me", GroupItem::Leave { group: id }).unwrap();
        assert!(c.groups[0].member("me").is_some());
        take(&mut c, "c", "me", GroupItem::Update(group("c", &["c"], 3))).unwrap();
        assert_eq!(c.groups[0].admin, "c");
    }

    #[test]
    fn a_message_from_an_admin_that_handed_over_before_its_group_came_is_shown() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                // a's message, then its handover, then the group itself.
                r.take_group_item(
                    &mut cs,
                    "me",
                    "a",
                    GroupItem::Message {
                        group: id.clone(),
                        message: PeerMessage {
                            id: "hi".into(),
                            body: "hi".into(),
                            reply_to: None,
                        },
                    },
                )?;
                r.take_group_item(
                    &mut cs,
                    "me",
                    "a",
                    GroupItem::Update(group("b", &["b", "me"], 2)),
                )?;
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(g.clone()))?;
                Ok::<_, RelayError>(())
            })
            .unwrap();
        assert_eq!(r.groups[0].admin, "b");
        let messages = store.read(|c| said(c, &id)).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].author_id, "a");
    }

    #[test]
    fn an_early_handover_older_than_the_group_doesnt_stop_a_newer_one() {
        let mut r = paired_with_admin();
        // a hands to b (v2); b hands back to a (v4); a hands to this
        // device (v6). v2 and v6 come first, then a's group at v5.
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("b", &["a", "b", "me"], 2)),
        )
        .unwrap();
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("me", &["b", "me"], 6)),
        )
        .unwrap();
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b", "me"], 5)),
        )
        .unwrap();
        let g = &r.groups[0];
        assert_eq!((g.admin.as_str(), g.version), ("me", 6));
        assert!(g.waiting.is_empty() && r.early_updates.is_empty());
    }

    #[test]
    fn early_handovers_for_many_groups_all_wait() {
        let mut r = paired_with_admin();
        for n in 0..(MOST_WAITING + 2) {
            let mut u = group("b", &["b", "me"], 2);
            u.id = format!("{n:032x}");
            take(&mut r, "me", "a", GroupItem::Update(u)).unwrap();
        }
        assert_eq!(r.early_updates.len(), MOST_WAITING + 2);
        let mut first = group("a", &["a", "b", "me"], 1);
        first.id = format!("{:032x}", 0);
        take(&mut r, "me", "a", GroupItem::Update(first)).unwrap();
        assert_eq!(r.groups[0].admin, "b");
    }

    #[test]
    fn a_long_run_of_updates_before_the_handover_still_ends_on_the_newest() {
        let mut r = paired_with_admin();
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b", "me"], 1)),
        )
        .unwrap();
        // b's own updates v3..v11 (renames, say) and its handover to this
        // device at v12 all come before a's handover to b at v2.
        for v in 3..=11 {
            let mut u = group("b", &["b", "me"], v);
            u.name = format!("v{v}");
            take(&mut r, "me", "b", GroupItem::Update(u)).unwrap();
        }
        take(
            &mut r,
            "me",
            "b",
            GroupItem::Update(group("me", &["me"], 12)),
        )
        .unwrap();
        assert!(r.groups[0].waiting.len() <= MOST_WAITING);
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("b", &["b", "me"], 2)),
        )
        .unwrap();
        let g = &r.groups[0];
        assert_eq!((g.admin.as_str(), g.version), ("me", 12));
        assert!(g.waiting.is_empty());
    }

    #[test]
    fn a_full_wait_list_keeps_the_newest_handover() {
        let mut waiting = Vec::new();
        wait_for_handover(&mut waiting, "b", group("c", &["c", "me"], 11));
        for v in 3..=10 {
            wait_for_handover(&mut waiting, "b", group("b", &["b", "c", "me"], v));
        }
        assert_eq!(waiting.len(), MOST_WAITING);
        assert!(waiting.iter().any(|(_, u)| u.version == 11));
        assert!(!waiting.iter().any(|(_, u)| u.version == 3));
        // The same one again isn't kept twice.
        wait_for_handover(&mut waiting, "b", group("c", &["c", "me"], 11));
        assert_eq!(waiting.len(), MOST_WAITING);
    }

    #[test]
    fn a_group_one_isnt_in_is_not_kept() {
        let mut r = paired_with_admin();
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b"], 1)),
        )
        .unwrap();
        assert!(r.groups.is_empty());
    }

    #[test]
    fn a_damaged_update_is_refused() {
        let mut r = paired_with_admin();
        let mut g = group("a", &["a", "me"], 1);
        g.id = "nothex".into();
        assert!(take(&mut r, "me", "a", GroupItem::Update(g)).is_err());
        let many: Vec<String> = (0..=MAX_MEMBERS).map(|i| format!("m{i}")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let mut g = group("m0", &refs, 1);
        g.members.push(GroupMember {
            endpoint_id: "me".into(),
            name: "me".into(),
        });
        assert!(take(&mut r, "me", "m0", GroupItem::Update(g)).is_err());
        // The admin must be a member.
        assert!(take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["b", "me"], 1))
        )
        .is_err());
    }

    #[test]
    fn only_members_post_and_a_member_who_leaves_stops() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        let msg = |text: &str| GroupItem::Message {
            group: id.clone(),
            message: PeerMessage {
                id: text.into(),
                body: text.into(),
                reply_to: None,
            },
        };
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(g.clone()))?;
                r.take_group_item(&mut cs, "me", "b", msg("hello"))?;
                // Not members (any more): held for an update that would
                // explain them, never shown without one.
                r.take_group_item(&mut cs, "me", "stranger", msg("x"))?;
                r.take_group_item(&mut cs, "me", "b", GroupItem::Leave { group: id.clone() })?;
                r.take_group_item(&mut cs, "me", "b", msg("again"))?;
                Ok::<_, RelayError>(())
            })
            .unwrap();
        let messages = store.read(|c| said(c, &id)).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].body, "hello");
        assert_eq!(messages[0].author_id, "b");
    }

    #[test]
    fn a_message_before_its_update_waits_for_it() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        let msg = |from_text: &str| GroupItem::Message {
            group: id.clone(),
            message: PeerMessage {
                id: from_text.into(),
                body: from_text.into(),
                reply_to: None,
            },
        };
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                // b's message comes before a's update: held, not refused.
                r.take_group_item(&mut cs, "me", "b", msg("early"))?;
                // So does one from a stranger, which the update won't explain.
                r.take_group_item(&mut cs, "me", "stranger", msg("spam"))?;
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(g.clone()))?;
                Ok::<_, RelayError>(())
            })
            .unwrap();
        let messages = store.read(|c| said(c, &id)).unwrap();
        let bodies: Vec<&str> = messages.iter().map(|m| m.body.as_str()).collect();
        assert_eq!(bodies, ["early"]);
        let held = |store: &crate::store::Store| {
            store
                .read(|c| {
                    Ok::<i64, RelayError>(c.query_row(
                        "SELECT COUNT(*) FROM group_held",
                        [],
                        |r| r.get(0),
                    )?)
                })
                .unwrap()
        };
        // The stranger's waits: a later update may make it a member.
        assert_eq!(held(&store), 1);

        // Version 2 (a rename) doesn't name it; version 3 adds it.
        let mut renamed = g.clone();
        renamed.name = "Renamed".into();
        renamed.version = 2;
        let mut added = group("a", &["a", "b", "me", "stranger"], 3);
        added.id = id.clone();
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(renamed))?;
                Ok::<_, RelayError>(())
            })
            .unwrap();
        assert_eq!(
            held(&store),
            1,
            "kept through an update that doesn't explain it"
        );
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(added))?;
                Ok::<_, RelayError>(())
            })
            .unwrap();
        let messages = store.read(|c| said(c, &id)).unwrap();
        let bodies: Vec<&str> = messages.iter().map(|m| m.body.as_str()).collect();
        assert_eq!(bodies, ["early", "spam"]);
        assert_eq!(held(&store), 0);
    }

    #[test]
    fn an_older_update_that_comes_late_explains_a_message_held_before() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let v1 = group("a", &["a", "b", "me"], 1);
        let id = v1.id.clone();
        let mut v2 = group("a", &["a", "me"], 2);
        v2.id = id.clone();
        let msg = |text: &str| GroupItem::Message {
            group: id.clone(),
            message: PeerMessage {
                id: text.into(),
                body: text.into(),
                reply_to: None,
            },
        };
        let write = |r: &mut Record, from: &str, item: GroupItem| {
            store
                .write(|c| {
                    let mut cs = Conversations::new(c);
                    r.take_group_item(&mut cs, "me", from, item)
                })
                .unwrap()
        };
        // b's message comes straight; the group's first version waits in
        // a mailbox, and the second, which removes b, comes first.
        write(&mut r, "b", msg("while a member"));
        std::thread::sleep(std::time::Duration::from_millis(5));
        write(&mut r, "a", GroupItem::Update(v2));
        std::thread::sleep(std::time::Duration::from_millis(5));
        // After the removal is known here: never shown.
        write(&mut r, "b", msg("after removal"));
        write(&mut r, "a", GroupItem::Update(v1));
        let bodies: Vec<String> = store
            .read(|c| said(c, &id))
            .unwrap()
            .into_iter()
            .map(|m| m.body)
            .collect();
        assert_eq!(bodies, ["while a member"]);
        assert_eq!(
            r.group(&id).unwrap().version,
            2,
            "the late update changes nothing else"
        );
    }

    #[test]
    fn an_older_update_cant_make_its_sender_admin_to_release_its_messages() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let mut v2 = group("a", &["a", "me"], 2);
        let id = v2.id.clone();
        let write = |r: &mut Record, from: &str, item: GroupItem| {
            store.write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", from, item)
            })
        };
        // "x" sends into the group before this device has it: held.
        write(
            &mut r,
            "x",
            GroupItem::Message {
                group: id.clone(),
                message: PeerMessage {
                    id: "sneaky".into(),
                    body: "sneaky".into(),
                    reply_to: None,
                },
            },
        )
        .unwrap();
        v2.id = id.clone();
        write(&mut r, "a", GroupItem::Update(v2)).unwrap();
        // An "older version" in which x is admin: refused, and x's
        // message stays unseen.
        let mut forged = group("x", &["x", "me"], 1);
        forged.id = id.clone();
        assert!(write(&mut r, "x", GroupItem::Update(forged)).is_err());
        let bodies = store.read(|c| said(c, &id)).unwrap();
        assert!(bodies.is_empty());
    }

    #[test]
    fn handovers_that_arrive_out_of_order_end_on_the_newest() {
        let mut r = paired_with_admin();
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b", "me"], 1)),
        )
        .unwrap();
        // a hands to b (v2), then b hands to this device (v3); v3 comes
        // first. It waits rather than being refused.
        take(
            &mut r,
            "me",
            "b",
            GroupItem::Update(group("me", &["me"], 3)),
        )
        .unwrap();
        assert_eq!(r.groups[0].admin, "a");
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("b", &["b", "me"], 2)),
        )
        .unwrap();
        let g = &r.groups[0];
        assert_eq!((g.admin.as_str(), g.version), ("me", 3));
        assert_eq!(g.former_admins, ["a", "b"]);
        assert!(g.waiting.is_empty());
        // A non-member's newer update doesn't wait.
        assert!(take(
            &mut r,
            "me",
            "x",
            GroupItem::Update(group("x", &["x", "me"], 9))
        )
        .is_err());
        assert!(r.groups[0].waiting.is_empty());
    }

    #[test]
    fn the_handover_still_goes_to_a_member_not_paired_here() {
        let mut r = Record::default();
        r.devices.trust("b", "B", 1);
        // This device was admin of a, b, c; c isn't paired here (b's
        // contact, say). It has handed over and left.
        let mut handed = handed_over(&group("me", &["me", "b", "c"], 1), "me").unwrap();
        handed.name = "Family".into();
        r.groups.push(handed.clone());
        let update = Payload::GroupUpdate {
            group: handed.shared(),
        };
        assert!(r.group_recipient(&update, "c").is_some());
        assert!(r.group_recipient(&update, "stranger").is_none());
        // An older update still queued, to someone removed before: no.
        let older = Payload::GroupUpdate {
            group: group("me", &["me", "b", "c", "d"], 1),
        };
        assert!(r.group_recipient(&older, "d").is_none());
        assert!(r.group_recipient(&older, "c").is_none());
        // Nor through another group d is still in.
        let mut other = group("me", &["me", "d"], 1);
        other.id = "fedcba9876543210fedcba9876543210".into();
        r.groups.push(other);
        assert!(r.is_group_contact("d"));
        assert!(r.group_recipient(&older, "d").is_none());
        // But d's removal, overtaken by a later change, still reaches it.
        let removal = Payload::GroupUpdate {
            group: group("me", &["me", "b", "c"], 1),
        };
        assert!(r.group_recipient(&removal, "d").is_some());
        r.groups.pop();
        // Not for a group it was removed from rather than left.
        r.groups[0].left_by_me = false;
        assert!(r.group_recipient(&update, "c").is_none());
    }

    #[test]
    fn a_handover_made_before_a_member_left_is_seen_as_stale() {
        let read = group("me", &["me", "b", "c"], 1);
        let mut now = read.clone();
        now.members.retain(|m| m.endpoint_id != "b");
        let handed = handed_over(&read, "me").unwrap();
        assert!(same_others(&read, &handed, "me"));
        assert!(!same_others(&now, &handed, "me"));
    }

    #[test]
    fn a_new_group_comes_only_from_a_paired_device() {
        let mut r = paired_with_admin();
        // "b" is a group contact here (a's group lists it), not paired.
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b", "me"], 1)),
        )
        .unwrap();
        assert!(r.is_group_contact("b"));
        let mut made_up = group("b", &["b", "me", "stranger"], 1);
        made_up.id = "fedcba9876543210fedcba9876543210".into();
        assert!(take(&mut r, "me", "b", GroupItem::Update(made_up)).is_err());
        assert_eq!(r.groups.len(), 1);
        assert!(!r.is_group_contact("stranger"));
    }

    #[test]
    fn a_leave_still_goes_to_a_contact_of_the_group_left() {
        let mut r = paired_with_admin();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        take(&mut r, "me", "a", GroupItem::Update(g)).unwrap();
        r.groups[0].left = true;
        assert!(!r.is_group_contact("b"));
        let leave = Payload::GroupLeave { group: id.clone() };
        assert!(r.group_recipient(&leave, "b").is_some());
        let message = Payload::GroupMessage {
            group: id,
            id: "m".into(),
            body: "hi".into(),
            reply_to: None,
        };
        assert!(r.group_recipient(&message, "b").is_none());
        assert!(
            r.group_recipient(&leave, "a").is_none(),
            "paired: the usual way"
        );
    }

    #[test]
    fn a_member_whose_copy_ended_untaken_is_behind_until_one_is_taken() {
        let mut r = paired_with_admin();
        let g = group("me", &["me", "a", "b"], 2);
        r.groups.push(g.clone());
        r.group_update_ended(&g, "a", false);
        r.group_update_ended(&g, "a", false);
        assert_eq!(r.groups[0].behind, ["a"]);
        // An older version's end says nothing about this one.
        let older = SavedGroup {
            version: 1,
            ..g.clone()
        };
        r.group_update_ended(&older, "b", false);
        assert_eq!(r.groups[0].behind, ["a"]);
        // Not a member any more: never behind.
        r.group_update_ended(&g, "stranger", false);
        assert_eq!(r.groups[0].behind, ["a"]);
        r.group_update_ended(&g, "a", true);
        assert!(r.groups[0].behind.is_empty());
    }

    #[test]
    fn a_rename_after_a_removal_doesnt_move_the_line() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let v1 = group("a", &["a", "b", "me"], 1);
        let id = v1.id.clone();
        let at = |members: &[&str], version: u64, name: &str| {
            let mut g = group("a", members, version);
            g.id = id.clone();
            g.name = name.into();
            g
        };
        let write = |r: &mut Record, from: &str, item: GroupItem| {
            store
                .write(|c| {
                    let mut cs = Conversations::new(c);
                    r.take_group_item(&mut cs, "me", from, item)
                })
                .unwrap()
        };
        write(&mut r, "a", GroupItem::Update(v1));
        // Version 3 removes b (version 2, a rename, is still on its way).
        write(&mut r, "a", GroupItem::Update(at(&["a", "me"], 3, "G")));
        std::thread::sleep(std::time::Duration::from_millis(5));
        write(
            &mut r,
            "b",
            GroupItem::Message {
                group: id.clone(),
                message: PeerMessage {
                    id: "m".into(),
                    body: "after removal".into(),
                    reply_to: None,
                },
            },
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        // A later rename, then the late version 2 that still names b.
        write(&mut r, "a", GroupItem::Update(at(&["a", "me"], 4, "H")));
        write(
            &mut r,
            "a",
            GroupItem::Update(at(&["a", "b", "me"], 2, "F")),
        );
        let shown = store.read(|c| said(c, &id)).unwrap();
        assert!(shown.is_empty(), "sent after b went: never shown");
    }

    #[test]
    fn an_update_sent_before_a_leave_doesnt_undo_it() {
        let mut r = paired_with_admin();
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "b", "me"], 1)),
        )
        .unwrap();
        r.groups[0].left = true;
        r.groups[0].left_by_me = true;
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "me"], 2)),
        )
        .unwrap();
        assert!(r.groups[0].left, "still left");
        // Removed by the admin and added again: back in.
        let mut r = paired_with_admin();
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "me"], 1)),
        )
        .unwrap();
        take(&mut r, "me", "a", GroupItem::Update(group("a", &["a"], 2))).unwrap();
        assert!(r.groups[0].left);
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "me"], 3)),
        )
        .unwrap();
        assert!(!r.groups[0].left);
    }

    /// A photo `id` from a member, saved at a fresh file in `dir`.
    fn photo(dir: &Path, group: &str, id: &str) -> (GroupItem, PathBuf) {
        let path = dir.join(format!("{id}.jpg"));
        std::fs::write(&path, b"not really a photo").unwrap();
        let attachment =
            crate::device_chat::files_attachment(&"ab".repeat(32), false, "beach.jpg", 18);
        let item = GroupItem::File {
            group: group.into(),
            id: id.into(),
            attachment,
            path: path.clone(),
            created: true,
        };
        (item, path)
    }

    #[test]
    fn a_photo_from_a_member_is_kept_with_where_it_was_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        let (item, path) = photo(dir.path(), &id, "p1");
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(g.clone()))?;
                r.take_group_item(&mut cs, "me", "b", item)
            })
            .unwrap();
        let conversation = group_conversation(&id);
        let shown = store
            .read(|c| crate::store::since(c, &conversation, None))
            .unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].author_id, "b");
        assert_eq!(shown[0].body, "");
        let attachment = &shown[0].attachments[0];
        assert_eq!(attachment.name, "beach.jpg");
        assert_eq!(attachment.mime, "image/jpeg");
        let kept = store
            .read(|c| Ok::<_, RelayError>(crate::store::file(c, &conversation, &attachment.id)));
        assert_eq!(kept.unwrap(), Some(path));
    }

    #[test]
    fn a_photo_before_its_update_waits_and_one_never_explained_goes() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        let (early, early_path) = photo(dir.path(), &id, "early");
        let (stranger, stranger_path) = photo(dir.path(), &id, "stranger");
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                // Before the group is here: both held, nothing shown.
                r.take_group_item(&mut cs, "me", "b", early)?;
                r.take_group_item(&mut cs, "me", "stranger", stranger)?;
                assert!(crate::store::is_held(c, &id, "b", "early")?);
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(g.clone()))
            })
            .unwrap();
        let shown = store
            .read(|c| crate::store::since(c, &group_conversation(&id), None))
            .unwrap();
        assert_eq!(shown.len(), 1, "the member's photo, once the update came");
        assert_eq!(shown[0].id, "early");
        assert_eq!(shown[0].attachments.len(), 1);
        assert!(early_path.exists());
        // This device leaves: the stranger's photo, still held, goes with
        // what was saved for it.
        r.groups[0].left = true;
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.release_held(&mut cs, &id, None)
            })
            .unwrap();
        assert!(!stranger_path.exists());
    }

    /// A held photo dropped unseen takes its file only when saving it made
    /// the file and nothing else names it: a file reused for it (the same
    /// content saved before) may be another attachment's.
    #[test]
    fn a_dropped_photo_leaves_a_file_another_attachment_uses() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        let (kept, kept_path) = photo(dir.path(), &id, "kept");
        // The same content again from a stranger: the file was reused.
        let reused = GroupItem::File {
            group: id.clone(),
            id: "reused".into(),
            attachment: crate::device_chat::files_attachment(
                &"ab".repeat(32),
                false,
                "beach.jpg",
                18,
            ),
            path: kept_path.clone(),
            created: false,
        };
        // Made for a stranger's photo, but since saved for a member's too.
        let (shared, shared_path) = photo(dir.path(), &id, "shared");
        let also = GroupItem::File {
            group: id.clone(),
            id: "also".into(),
            attachment: crate::device_chat::files_attachment(
                &"cd".repeat(32),
                false,
                "dunes.jpg",
                18,
            ),
            path: shared_path.clone(),
            created: false,
        };
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(g.clone()))?;
                r.take_group_item(&mut cs, "me", "b", kept)?;
                r.take_group_item(&mut cs, "me", "stranger", reused)?;
                r.take_group_item(&mut cs, "me", "stranger", shared)?;
                r.take_group_item(&mut cs, "me", "b", also)
            })
            .unwrap();
        r.groups[0].left = true;
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.release_held(&mut cs, &id, None)
            })
            .unwrap();
        assert!(kept_path.exists(), "not made for the dropped photo");
        assert!(shared_path.exists(), "a member's photo uses it");
        // Nothing else names a file made for a dropped photo: it goes.
        let (lone, lone_path) = photo(dir.path(), &id, "lone");
        r.groups[0].left = false;
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "stranger", lone)
            })
            .unwrap();
        r.groups[0].left = true;
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.release_held(&mut cs, &id, None)
            })
            .unwrap();
        assert!(!lone_path.exists());
    }

    /// A message or file queued for a member that has since gone isn't
    /// sent; the update that tells it, or a leave, still is.
    #[test]
    fn a_copy_for_a_member_no_longer_in_the_group_isnt_sent() {
        let mut r = paired_with_admin();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        take(&mut r, "me", "a", GroupItem::Update(g.clone())).unwrap();
        let message = Payload::GroupMessage {
            group: id.clone(),
            id: "m".into(),
            body: "hi".into(),
            reply_to: None,
        };
        let file = Payload::GroupFile {
            group: id.clone(),
            id: "p".into(),
            hash: "02".repeat(32),
            collection: false,
            name: "beach.jpg".into(),
            size: 18,
            hashes: vec!["02".repeat(32)],
        };
        assert!(!r.not_in_group(&message, "b"));
        assert!(!r.not_in_group(&file, "b"));
        take(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("a", &["a", "me"], 2)),
        )
        .unwrap();
        assert!(r.not_in_group(&message, "b"));
        assert!(r.not_in_group(&file, "b"));
        assert!(!r.not_in_group(&Payload::GroupUpdate { group: g }, "b"));
        assert!(!r.not_in_group(&Payload::GroupLeave { group: id }, "b"));
    }

    /// What was queued before this device left a group isn't sent after:
    /// it sends nothing more there. Its leave still goes.
    #[test]
    fn a_copy_queued_before_this_device_left_isnt_sent() {
        let mut r = paired_with_admin();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        take(&mut r, "me", "a", GroupItem::Update(g)).unwrap();
        let message = Payload::GroupMessage {
            group: id.clone(),
            id: "m".into(),
            body: "hi".into(),
            reply_to: None,
        };
        let file = Payload::GroupFile {
            group: id.clone(),
            id: "p".into(),
            hash: "02".repeat(32),
            collection: false,
            name: "beach.jpg".into(),
            size: 18,
            hashes: vec!["02".repeat(32)],
        };
        assert!(!r.not_in_group(&message, "b"));
        r.groups[0].left = true;
        assert!(r.not_in_group(&message, "b"));
        assert!(r.not_in_group(&file, "b"));
        assert!(!r.not_in_group(&Payload::GroupLeave { group: id }, "b"));
    }

    #[test]
    fn a_photo_isnt_taken_in_a_group_left() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = paired_with_admin();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        take(&mut r, "me", "a", GroupItem::Update(g)).unwrap();
        r.groups[0].left = true;
        let (item, _) = photo(dir.path(), &id, "late");
        assert!(take(&mut r, "me", "b", item).is_err());
    }

    #[test]
    fn a_group_photo_goes_to_a_group_contact_and_on_the_wire() {
        let mut r = paired_with_admin();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        take(&mut r, "me", "a", GroupItem::Update(g)).unwrap();
        let file = Payload::GroupFile {
            group: id.clone(),
            id: "p".into(),
            hash: "02".repeat(32),
            collection: false,
            name: "beach.jpg".into(),
            size: 18,
            hashes: vec!["02".repeat(32)],
        };
        assert!(file.is_group());
        assert!(r.group_recipient(&file, "b").is_some(), "a group contact");
        let files = Payload::Files {
            hash: "02".repeat(32),
            collection: false,
            name: "beach.jpg".into(),
            size: 18,
            hashes: vec!["02".repeat(32)],
        };
        assert!(
            r.group_recipient(&files, "b").is_none(),
            "not outside the group"
        );
        assert!(matches!(
            outgoing(&file),
            Some(crate::device::DeviceMsg::GroupFile { hash, .. }) if hash == [2; 32]
        ));
        assert!(file.offer().is_some());
    }

    /// `r` (paired with admin "a") in group `id` of "a", "b" and "me",
    /// with a message from b, and one held from c, not a member yet.
    fn in_group_with_messages(
        r: &mut Record,
        store: &crate::store::Store,
        g: &SavedGroup,
    ) -> Result<(), RelayError> {
        let msg = |text: &str| GroupItem::Message {
            group: g.id.clone(),
            message: PeerMessage {
                id: text.into(),
                body: text.into(),
                reply_to: None,
            },
        };
        store.write(|c| {
            let mut cs = Conversations::new(c);
            r.take_group_item(&mut cs, "me", "a", GroupItem::Update(g.clone()))?;
            r.take_group_item(&mut cs, "me", "b", msg("hello"))?;
            r.take_group_item(&mut cs, "me", "c", msg("early"))
        })
    }

    fn delete(
        r: &mut Record,
        store: &crate::store::Store,
        id: &str,
    ) -> Result<Vec<std::path::PathBuf>, RelayError> {
        store.write(|c| r.delete_group(&mut Conversations::new(c), id))
    }

    fn held(store: &crate::store::Store, id: &str) -> i64 {
        store.read(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM group_held WHERE grp = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap()
        })
    }

    fn bodies(store: &crate::store::Store, id: &str) -> Vec<String> {
        store
            .read(|c| crate::store::since(c, &group_conversation(id), None))
            .unwrap()
            .into_iter()
            .map(|m| m.body)
            .collect()
    }

    #[test]
    fn a_group_still_in_isnt_deleted() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        in_group_with_messages(&mut r, &store, &g).unwrap();
        let err = delete(&mut r, &store, &g.id).unwrap_err();
        assert!(
            matches!(&err, RelayError::Declined { reason } if reason == "Leave the group first"),
            "{err:?}"
        );
        assert_eq!(r.groups.len(), 1);
        assert!(r.deleted_groups.is_empty());
        assert_eq!(bodies(&store, &g.id), ["hello"]);
        assert_eq!(held(&store, &g.id), 1);
        assert!(delete(&mut r, &store, "fedcba9876543210fedcba9876543210").is_err());
    }

    #[test]
    fn a_group_left_is_deleted_and_nothing_else() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        in_group_with_messages(&mut r, &store, &g).unwrap();
        let mut other = group("a", &["a", "b", "me"], 1);
        other.id = "fedcba9876543210fedcba9876543210".into();
        other.name = "Other".into();
        in_group_with_messages(&mut r, &store, &other).unwrap();
        // An attachment only this group uses, one it shares with the
        // other group, and the other group's own.
        store
            .write(|c| {
                let here = group_conversation(&g.id);
                let there = group_conversation(&other.id);
                crate::store::set_file(c, &here, "a1", Path::new("/kept/only"))?;
                crate::store::set_file(c, &here, "a2", Path::new("/kept/shared"))?;
                crate::store::set_file(c, &there, "a3", Path::new("/kept/shared"))?;
                crate::store::set_file(c, &there, "a4", Path::new("/kept/theirs"))?;
                Ok::<_, RelayError>(())
            })
            .unwrap();
        r.groups[0].left = true;

        let files = delete(&mut r, &store, &g.id).unwrap();
        assert_eq!(files, [std::path::PathBuf::from("/kept/only")]);
        assert!(r.group(&g.id).is_none());
        assert_eq!(r.deleted_groups, std::slice::from_ref(&g.id));
        assert!(bodies(&store, &g.id).is_empty());
        assert_eq!(held(&store, &g.id), 0);
        let here = group_conversation(&g.id);
        assert!(store.read(|c| crate::store::file(c, &here, "a1")).is_none());
        // The other group is as it was.
        assert!(r.group(&other.id).is_some());
        assert_eq!(bodies(&store, &other.id), ["hello"]);
        assert_eq!(held(&store, &other.id), 1);
        let there = group_conversation(&other.id);
        assert!(store
            .read(|c| crate::store::file(c, &there, "a3"))
            .is_some());
    }

    #[test]
    fn a_later_update_for_a_deleted_group_is_dropped() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        in_group_with_messages(&mut r, &store, &g).unwrap();
        r.groups[0].left = true;
        r.groups[0].left_by_me = true;
        delete(&mut r, &store, &g.id).unwrap();

        // The admin renames it, still listing this device (sent before it
        // heard of the leave, and kept in a mailbox): taken, and dropped.
        let mut renamed = group("a", &["a", "b", "me"], 2);
        renamed.name = "Renamed".into();
        let late = GroupItem::Message {
            group: g.id.clone(),
            message: PeerMessage {
                id: "late".into(),
                body: "late".into(),
                reply_to: None,
            },
        };
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(renamed))?;
                r.take_group_item(&mut cs, "me", "b", late)?;
                r.take_group_item(
                    &mut cs,
                    "me",
                    "b",
                    GroupItem::Leave {
                        group: g.id.clone(),
                    },
                )
            })
            .unwrap();
        assert!(r.groups.is_empty());
        assert!(bodies(&store, &g.id).is_empty());
        assert_eq!(held(&store, &g.id), 0);
    }

    /// A deleted group had a photo received here, one held from a sender
    /// not explained yet, and one reused from a file a device conversation
    /// uses: the photos only it made go, the shared file stays. A photo
    /// that comes after is taken and its saved file removed.
    #[test]
    fn a_deleted_groups_received_photos_go_and_a_file_another_uses_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let g = group("a", &["a", "b", "me"], 1);
        let (shown, shown_path) = photo(dir.path(), &g.id, "p1");
        let (held_photo, held_path) = photo(dir.path(), &g.id, "p2");
        // Saved for a device conversation first; the group's copy reused it.
        let shared_path = dir.path().join("shared.jpg");
        std::fs::write(&shared_path, b"shared").unwrap();
        let shared = GroupItem::File {
            group: g.id.clone(),
            id: "p3".into(),
            attachment: crate::device_chat::files_attachment(
                &"cd".repeat(32),
                false,
                "shared.jpg",
                6,
            ),
            path: shared_path.clone(),
            created: false,
        };
        store
            .write(|c| {
                crate::store::set_file(c, "device:a", "s1", &shared_path)?;
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "a", GroupItem::Update(g.clone()))?;
                r.take_group_item(&mut cs, "me", "b", shown)?;
                r.take_group_item(&mut cs, "me", "b", shared)?;
                // c isn't a member yet: held, with its file.
                r.take_group_item(&mut cs, "me", "c", held_photo)
            })
            .unwrap();
        assert_eq!(held(&store, &g.id), 1);
        r.groups[0].left = true;

        let mut files = delete(&mut r, &store, &g.id).unwrap();
        files.sort();
        let mut expected = vec![shown_path.clone(), held_path.clone()];
        expected.sort();
        assert_eq!(files, expected, "not the file the device conversation uses");
        assert_eq!(held(&store, &g.id), 0);
        assert!(bodies(&store, &g.id).is_empty());
        assert!(store
            .read(|c| crate::store::file_in_use(c, &shared_path))
            .unwrap());

        // A photo that comes after: Done for the sender, and what was
        // saved for it goes; one reused from another conversation stays.
        let (late, late_path) = photo(dir.path(), &g.id, "p4");
        let reused = GroupItem::File {
            group: g.id.clone(),
            id: "p5".into(),
            attachment: crate::device_chat::files_attachment(
                &"cd".repeat(32),
                false,
                "shared.jpg",
                6,
            ),
            path: shared_path.clone(),
            created: false,
        };
        store
            .write(|c| {
                let mut cs = Conversations::new(c);
                r.take_group_item(&mut cs, "me", "b", late)?;
                r.take_group_item(&mut cs, "me", "b", reused)
            })
            .unwrap();
        assert!(!late_path.exists());
        assert!(shared_path.exists());
        assert!(bodies(&store, &g.id).is_empty());
        assert_eq!(held(&store, &g.id), 0);
    }

    #[test]
    fn a_deleted_groups_folder_keeps_a_file_still_named() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("group-x");
        std::fs::create_dir_all(kept.join("a/b")).unwrap();
        std::fs::create_dir_all(kept.join("c")).unwrap();
        std::fs::write(kept.join("c/named.jpg"), b"x").unwrap();
        let mut files = Vec::new();
        files_under(&kept, &mut files);
        assert_eq!(files, vec![kept.join("c/named.jpg")]);
        remove_empty_dirs(&kept);
        assert!(!kept.join("a").exists());
        assert!(kept.join("c/named.jpg").exists());
        std::fs::remove_file(kept.join("c/named.jpg")).unwrap();
        remove_empty_dirs(&kept);
        assert!(!kept.exists());
    }

    #[test]
    fn deleted_groups_are_remembered_up_to_a_limit() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        for i in 0..MOST_DELETED + 2 {
            let mut g = group("a", &["a", "me"], 1);
            g.id = format!("{i:032x}");
            take(&mut r, "me", "a", GroupItem::Update(g.clone())).unwrap();
            r.group_mut(&g.id).unwrap().left = true;
            delete(&mut r, &store, &g.id).unwrap();
        }
        assert_eq!(r.deleted_groups.len(), MOST_DELETED);
        assert_eq!(r.deleted_groups[0], format!("{:032x}", 2));
        assert!(r.groups.is_empty());
    }

    #[test]
    fn group_ids_and_conversations() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(conversation_group(&group_conversation(id)), Some(id));
        assert_eq!(conversation_group("group:../x"), None);
        assert_eq!(conversation_group("device:abc"), None);
    }

    #[test]
    fn what_the_admin_changes_shows_as_lines_on_a_member_once() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let v1 = group("a", &["a", "b", "me"], 1);
        let id = v1.id.clone();
        let at = |admin: &str, members: &[&str], version: u64| {
            let mut g = group(admin, members, version);
            g.id = id.clone();
            g
        };
        let write = |r: &mut Record, from: &str, item: GroupItem| {
            store
                .write(|c| {
                    let mut cs = Conversations::new(c);
                    r.take_group_item(&mut cs, "me", from, item)
                })
                .unwrap()
        };
        // A group new here: no line.
        write(&mut r, "a", GroupItem::Update(v1));
        assert!(events(&store, &id).is_empty());
        let added = at("a", &["a", "b", "me", "c"], 2);
        write(&mut r, "a", GroupItem::Update(added.clone()));
        // The same update again (a retry) adds nothing.
        write(&mut r, "a", GroupItem::Update(added));
        write(
            &mut r,
            "a",
            GroupItem::Update(at("a", &["a", "me", "c"], 3)),
        );
        write(
            &mut r,
            "a",
            GroupItem::Update(at("a", &["a", "me", "c"], 4).renamed("Weekend")),
        );
        // A member leaving, twice.
        let leave = || GroupItem::Leave { group: id.clone() };
        write(&mut r, "c", leave());
        write(&mut r, "c", leave());
        // Named as this device shows them: "a" is the trusted device "A".
        assert_eq!(
            events(&store, &id),
            [
                "A added c",
                "A removed b",
                "A renamed the group to Weekend",
                "c left",
            ]
        );
        // The admin leaves, handing the group to this device.
        write(
            &mut r,
            "a",
            GroupItem::Update(at("me", &["me"], 5).renamed("Weekend")),
        );
        assert_eq!(
            events(&store, &id).last().unwrap(),
            "A left. You're now the admin"
        );
        // Lines never count as a member's message.
        assert!(store.read(|c| said(c, &id)).unwrap().is_empty());
    }

    #[test]
    fn a_member_sees_its_own_removal_and_return_and_nothing_between() {
        let mut r = paired_with_admin();
        let store = crate::store::Store::in_memory();
        let id = group("a", &[], 1).id;
        let write = |r: &mut Record, item: GroupItem| {
            store
                .write(|c| {
                    let mut cs = Conversations::new(c);
                    r.take_group_item(&mut cs, "me", "a", item)
                })
                .unwrap()
        };
        write(&mut r, GroupItem::Update(group("a", &["a", "b", "me"], 1)));
        write(&mut r, GroupItem::Update(group("a", &["a", "b"], 2)));
        // Out of the group: what changes in it isn't shown.
        write(&mut r, GroupItem::Update(group("a", &["a"], 3)));
        write(&mut r, GroupItem::Update(group("a", &["a", "me"], 4)));
        assert_eq!(events(&store, &id), ["You were removed", "A added you"]);
        // Out again, and a change missed while out (b removed, a rename):
        // the return is the only line.
        write(&mut r, GroupItem::Update(group("a", &["a", "b"], 5)));
        write(
            &mut r,
            GroupItem::Update(group("a", &["a", "me"], 7).renamed("Weekend")),
        );
        assert_eq!(
            events(&store, &id),
            [
                "You were removed",
                "A added you",
                "You were removed",
                "A added b",
                "A added you"
            ]
        );
    }

    #[test]
    fn the_admins_own_changes_read_as_its_own() {
        let mut r = Record::default();
        r.devices.trust("b", "Tablet", 1);
        let before = group("me", &["me", "b", "c"], 1);
        let mut after = group("me", &["me", "c"], 2).renamed("Weekend");
        after.id = before.id.clone();
        let lines: Vec<String> = r
            .group_events(&before, &after, "me")
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        assert_eq!(
            lines,
            ["You removed Tablet", "You renamed the group to Weekend"]
        );
        let handed = handed_over(&after, "me").unwrap();
        let lines: Vec<String> = r
            .group_events(&after, &handed, "me")
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        assert_eq!(lines, ["You left. c is now the admin"]);
    }

    #[test]
    fn a_message_cant_take_an_events_place() {
        let mut r = paired_with_admin();
        let g = group("a", &["a", "b", "me"], 1);
        let id = g.id.clone();
        take(&mut r, "me", "a", GroupItem::Update(g)).unwrap();
        let fake = GroupItem::Message {
            group: id,
            message: PeerMessage {
                id: format!("{EVENT_ID}2:renamed"),
                body: "b renamed the group".into(),
                reply_to: None,
            },
        };
        assert!(take(&mut r, "me", "b", fake).is_err());
    }

    #[test]
    fn a_handover_that_crossed_a_leave_reads_as_one_handover() {
        let store = crate::store::Store::in_memory();
        let write = |r: &mut Record, me: &str, from: &str, item: GroupItem| {
            store
                .write(|c| {
                    let mut cs = Conversations::new(c);
                    r.take_group_item(&mut cs, me, from, item)
                })
                .unwrap()
        };
        // This device left plainly; a's handover to it crossed that, so it
        // hands on to c, and says so.
        let mut r = paired_with_admin();
        r.devices.trust("c", "C", 1);
        let mut g = group("a", &["a", "me", "c"], 1);
        g.left = true;
        g.left_by_me = true;
        let id = g.id.clone();
        r.groups.push(g);
        write(
            &mut r,
            "me",
            "a",
            GroupItem::Update(group("me", &["me", "c"], 2)),
        );
        assert_eq!(events(&store, &id), ["You left. C is now the admin"]);

        // At c (its own conversation): the handover to this device, its
        // Leave (no line: it is still admin), then its handover to c.
        let store = crate::store::Store::in_memory();
        let write = |r: &mut Record, from: &str, item: GroupItem| {
            store
                .write(|c| {
                    let mut cs = Conversations::new(c);
                    r.take_group_item(&mut cs, "c", from, item)
                })
                .unwrap()
        };
        let mut c = paired_with_admin();
        c.devices.trust("me", "Me", 1);
        write(
            &mut c,
            "a",
            GroupItem::Update(group("a", &["a", "me", "c"], 1)),
        );
        write(&mut c, "a", GroupItem::Update(group("me", &["me", "c"], 2)));
        write(&mut c, "me", GroupItem::Leave { group: id.clone() });
        write(&mut c, "me", GroupItem::Update(group("c", &["c"], 3)));
        assert_eq!(
            events(&store, &id),
            [
                "A left. Me is now the admin",
                "Me left. You're now the admin"
            ]
        );
    }
}
