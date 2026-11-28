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
//! In this first step every member a message goes to must be a trusted
//! device of the sender; members it hasn't paired with are skipped (and
//! shown so). Members introduced by the admin come next.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use chat_core::{
    ChatError, ChatRepo, Message, MessageStatus, OutgoingMessage, RemoteConversation, RemoteStream,
    EVENT_AUTHOR_ID,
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
    Message { group: String, message: PeerMessage },
    Update(SavedGroup),
    Leave { group: String },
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
            Payload::GroupUpdate { group: sent }
                if self.devices.get(to).is_none()
                    && self.group(&sent.id).is_some_and(|g| g.left_by_me) =>
            {
                let name = sent.member(to)?.name.clone();
                if let Some(known) = self.group_contacts.get(to) {
                    return Some(known.clone());
                }
                let mut fresh = crate::trust::Devices::default();
                fresh.trust(to, &name, 0);
                fresh.list.pop()
            }
            _ if payload.is_group() => self.group_contact(to),
            _ => None,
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
        match item {
            GroupItem::Message { group, message } => {
                if message.id.is_empty()
                    || message.id.chars().count() > crate::device_chat::MAX_ID_CHARS
                    || message.id.starts_with(EVENT_ID)
                {
                    return refuse("A message id that isn't usable");
                }
                let body = crate::model::clean_note(&message.body)?;
                let member = match self.group(&group) {
                    Some(g) if g.left => return refuse("This device has left the group"),
                    Some(g) => g.member(from).cloned(),
                    None => None,
                };
                let Some(member) = member else {
                    // The admin's update that adds the group or the sender
                    // may not have arrived yet (it travels separately):
                    // the message waits here for it, so the sender's copy
                    // isn't lost. One the update never explains expires.
                    let kept = serde_json::json!({ "body": body, "reply_to": message.reply_to });
                    if crate::store::hold_group_message(
                        c.connection(),
                        &group,
                        from,
                        &message.id,
                        &kept.to_string(),
                        now_ms(),
                        MOST_HELD,
                    )? {
                        return Ok(());
                    }
                    return refuse("You aren't a member of that group here");
                };
                self.add_group_message(
                    c,
                    &group,
                    from,
                    &member.name,
                    message.id,
                    body,
                    message.reply_to,
                )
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
                        let left_by_me = g.left_by_me && mine;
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
                        wait_for_handover(&mut self.early_updates, from, update);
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
                        self.groups.push(SavedGroup {
                            joined_at: now_ms(),
                            waiting: early,
                            ..update
                        })
                    }
                }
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
                self.release_held(c, &id, None)
            }
            GroupItem::Leave { group } => {
                let Some(g) = self.group(&group) else {
                    return Ok(());
                };
                let Some(member) = g.member(from).filter(|_| from != me) else {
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
        for (sender, message, kept, at) in held {
            if now - at > HELD_FOR_MS {
                continue;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&kept) else {
                continue;
            };
            let Some(g) = self.group(id).filter(|g| !g.left) else {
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
                crate::store::hold_group_message(
                    c.connection(),
                    id,
                    &sender,
                    &message,
                    &kept,
                    at,
                    MOST_HELD,
                )?;
                continue;
            };
            let Ok(body) = crate::model::clean_note(value["body"].as_str().unwrap_or_default())
            else {
                continue;
            };
            let reply_to = value["reply_to"].as_str().map(String::from);
            self.add_group_message(c, id, &sender, &name, message, body, reply_to)?;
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
        let by = name(&before.admin, before);
        let at = event_id(after);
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
    /// sender's own name here when it is a trusted device.
    #[allow(clippy::too_many_arguments)]
    fn add_group_message(
        &self,
        c: &mut Conversations<'_>,
        group: &str,
        from: &str,
        member_name: &str,
        id: String,
        body: String,
        reply_to: Option<String>,
    ) -> Result<(), RelayError> {
        let author = self
            .devices
            .get(from)
            .filter(|d| d.trust == SavedTrust::Trusted)
            .map(|d| d.shown_name().to_string())
            .unwrap_or_else(|| member_name.to_string());
        c.add(
            &group_conversation(group),
            Message {
                id,
                author,
                author_id: from.to_string(),
                body,
                reply_to,
                ..Message::default()
            },
        )?;
        Ok(())
    }

    /// Pending deliveries of group message `id` in group `group`.
    fn pending_group_message(&self, group: &str, id: &str) -> usize {
        self.deliveries
            .iter()
            .filter(|d| matches!(&d.payload, Payload::GroupMessage { group: g, id: m, .. } if g == group && m == id))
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
        let me = self.me().await?;
        let group = id.to_string();
        let conversation = group_conversation(id);
        let waiters = Arc::clone(&self.outbox.waiters);
        let (message, firsts, to_wake) = self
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
                    let message = match c.get(&conversation, &message.id)? {
                        Some(found) if found.status == MessageStatus::Failed => {
                            c.set_status(&conversation, &found.id, MessageStatus::Queued)?;
                            c.get(&conversation, &found.id)?.unwrap_or(found)
                        }
                        Some(found) => return Ok((found, Vec::new(), Vec::new())),
                        None => c.add(
                            &conversation,
                            Message {
                                status: MessageStatus::Queued,
                                ..message
                            },
                        )?,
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
                        let delivery = new_id();
                        r.queue_message(
                            &delivery,
                            to,
                            Payload::GroupMessage {
                                group: group.clone(),
                                id: message.id.clone(),
                                body: message.body.clone(),
                                reply_to: message.reply_to.clone(),
                            },
                            now_ms(),
                        );
                        let (tx, rx) = oneshot::channel();
                        lock(&waiters).entry(hex(&delivery)).or_default().push(tx);
                        firsts.push(rx);
                        woken.push(to.clone());
                    }
                    if woken.is_empty() {
                        // Everyone has it already.
                        c.set_status(&conversation, &message.id, MessageStatus::Sent)?;
                    }
                    Ok((message, firsts, woken))
                })
            })
            .await?;
        for to in &to_wake {
            self.wake(to);
        }
        Ok((message, firsts))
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
/// `MOST_WAITING`: when full, the lowest version goes, so a newer
/// handover is never pushed out by older updates that came after it.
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
            .min_by_key(|(_, (_, u))| u.version)
            .map(|(i, _)| i)
        {
            waiting.remove(lowest);
        }
    }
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
                detail: "photos and files in groups come in a later version".into(),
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
}
