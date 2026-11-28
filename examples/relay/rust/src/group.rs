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
/// How long a held message waits for the update that explains it.
const HELD_FOR_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The most deleted groups remembered (`Record::deleted_groups`), so a
/// late update doesn't bring one back; the oldest is forgotten first.
pub const MOST_DELETED: usize = 256;
const PREFIX: &str = "group:";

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
            Payload::GroupLeave { group } if self.devices.get(to).is_none() => {
                let name = self.group(group)?.member(to)?.name.clone();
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
        let group_id = match &item {
            GroupItem::Message { group, .. } | GroupItem::Leave { group } => group,
            GroupItem::Update(update) => &update.id,
        };
        if self.deleted_groups.contains(group_id) {
            // Deleted here: taken, so the sender stops, and dropped, so a
            // late update (from a mailbox, say) doesn't bring it back.
            return Ok(());
        }
        match item {
            GroupItem::Message { group, message } => {
                if message.id.is_empty()
                    || message.id.chars().count() > crate::device_chat::MAX_ID_CHARS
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
                if from != update.admin {
                    return refuse("Only the group's admin changes it");
                }
                let mine = update.member(me).is_some();
                let paired = self
                    .devices
                    .get(from)
                    .is_some_and(|d| d.trust == SavedTrust::Trusted);
                let id = update.id.clone();
                match self.group_mut(&update.id) {
                    Some(g) => {
                        if g.admin != from {
                            return refuse("Only the group's admin changes it");
                        }
                        if update.version < g.version {
                            // Older, arriving late (by mailbox, say): it
                            // may explain a message held before the
                            // version this device has left its sender out.
                            return self.release_held(c, &id, Some(&update.members));
                        }
                        if update.version == g.version {
                            // Already here: a retry.
                            return Ok(());
                        }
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
                        *g = SavedGroup {
                            left: !mine || left_by_me,
                            left_by_me,
                            joined_at: g.joined_at,
                            removed_at,
                            ..update
                        };
                    }
                    // Not added, or already removed before it arrived:
                    // nothing to keep.
                    None if !mine => {}
                    // A group is new here only from a device paired here:
                    // a group contact can't make itself an admin and bring
                    // others in as contacts.
                    None if !paired => {
                        return refuse("A group comes only from a device paired with this one");
                    }
                    None => self.groups.push(SavedGroup {
                        joined_at: now_ms(),
                        ..update
                    }),
                }
                self.release_held(c, &id, None)
            }
            GroupItem::Leave { group } => {
                if let Some(g) = self.group_mut(&group) {
                    if from != me && g.member(from).is_some() {
                        g.members.retain(|m| m.endpoint_id != from);
                        g.removed_at.insert(from.to_string(), now_ms());
                    }
                }
                Ok(())
            }
        }
    }

    /// Deletes group `id`, which this device has left or was removed
    /// from: its record, its conversation and messages, and the messages
    /// held for it. It is remembered as deleted, so a later item for it is
    /// dropped. Returns the files only its attachments used (a file the
    /// history still names isn't one), to remove once this is saved.
    pub(crate) fn delete_group(
        &mut self,
        c: &mut Conversations<'_>,
        id: &str,
    ) -> Result<Vec<std::path::PathBuf>, RelayError> {
        let g = self.group(id).ok_or_else(|| no_group(id))?;
        if !g.left {
            return Err(RelayError::Declined {
                reason: "Leave the group first".into(),
            });
        }
        self.groups.retain(|g| g.id != id);
        self.deleted_groups.retain(|g| g != id);
        self.deleted_groups.push(id.to_string());
        let extra = self.deleted_groups.len().saturating_sub(MOST_DELETED);
        self.deleted_groups.drain(..extra);
        crate::store::drop_held(c.connection(), id)?;
        let mut files = crate::store::delete_conversation(c.connection(), &group_conversation(id))?;
        let named: Vec<&str> = self
            .transfers
            .iter()
            .filter_map(|t| match &t.item {
                crate::record::SavedItem::File { file: Some(f), .. } => Some(f.as_str()),
                _ => None,
            })
            .collect();
        files.retain(|path| {
            !named.iter().any(|f| {
                std::path::Path::new(f) == path
                    || path
                        .file_name()
                        .is_some_and(|n| n == std::ffi::OsStr::new(f))
            })
        });
        Ok(files)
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
        let me = self.me().await?;
        let others: Vec<String> = {
            let record = self.record.get();
            let g = record.group(&id).ok_or_else(|| no_group(&id))?;
            if g.left {
                return Ok(());
            }
            reachable_members(&record, g, &me)
        };
        let group = id.clone();
        self.rt
            .command("leave-group", move |state| {
                state.change(|r| {
                    if let Some(g) = r.group_mut(&group) {
                        g.left = true;
                        g.left_by_me = true;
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

    /// Deletes a group conversation this device has left or was removed
    /// from, as Messages deletes a conversation: the group, its messages,
    /// messages held for it and files only its attachments used. Nothing
    /// is sent; a later update for it is dropped, so it doesn't come back.
    /// A group this device is still in is refused: leave it first.
    pub async fn delete_group(&self, id: String) -> Result<(), RelayError> {
        let group = id.clone();
        let files = self
            .rt
            .command("delete-group", move |state| {
                state.change_with(|r, c| r.delete_group(c, &group))
            })
            .await?;
        // Only what Relay keeps itself: the conversation's copies of what
        // it sent, and received files in the inbox. A file the person
        // picked elsewhere, or one saved where the Files app shows it,
        // stays theirs.
        let kept = self
            .peer_logs
            .get(&group_conversation(&id))?
            .dir()
            .to_path_buf();
        for path in files {
            if path.starts_with(&kept) || path.starts_with(&self.inbox) {
                if let Err(e) = std::fs::remove_file(&path) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        forge_runtime::logging::warn!("a deleted group's file stayed: {e}");
                    }
                }
            }
        }
        if let Err(e) = std::fs::remove_dir_all(&kept) {
            if e.kind() != std::io::ErrorKind::NotFound {
                forge_runtime::logging::warn!("a deleted group's folder stayed: {e}");
            }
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
        let (saved, firsts, to) = self
            .rt
            .command("change-group", move |state| {
                state.change(|r| {
                    match r.group_mut(&saved.id) {
                        // Made from the group as it was read: another
                        // change since then would be lost, so this one is
                        // refused instead.
                        Some(g) if g.version + 1 != saved.version || g.left => {
                            return Err(RelayError::Declined {
                                reason: "The group changed meanwhile: try again".into(),
                            });
                        }
                        // A new version goes to every member: none is
                        // behind on it yet.
                        Some(g) => {
                            *g = SavedGroup {
                                behind: Vec::new(),
                                ..saved.clone()
                            }
                        }
                        None => r.groups.push(SavedGroup {
                            behind: Vec::new(),
                            ..saved.clone()
                        }),
                    }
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
    use std::path::Path;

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
        }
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
        // Another device claiming to be admin of the same group: refused.
        assert!(take(
            &mut r,
            "me",
            "b",
            GroupItem::Update(group("b", &["b", "me"], 5))
        )
        .is_err());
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
        let messages = store
            .read(|c| crate::store::since(c, &group_conversation(&id), None))
            .unwrap();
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
        let messages = store
            .read(|c| crate::store::since(c, &group_conversation(&id), None))
            .unwrap();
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
        let messages = store
            .read(|c| crate::store::since(c, &group_conversation(&id), None))
            .unwrap();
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
            .read(|c| crate::store::since(c, &group_conversation(&id), None))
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
        let shown = store
            .read(|c| crate::store::since(c, &group_conversation(&id), None))
            .unwrap();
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
}
