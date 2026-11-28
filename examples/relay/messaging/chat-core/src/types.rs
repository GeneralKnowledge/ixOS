//! The chat domain: what crosses (or will cross) the FFI boundary.

use std::collections::BTreeMap;

use forge_net::NetError;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// One chat room as the conversation list shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    /// `sent_at` of the newest message the server knows of, in Unix
    /// milliseconds. `None` for an empty room.
    pub last_message_at: Option<i64>,
    /// Messages from other people this account has not read. With a server
    /// that keeps read cursors (`read_up_to` is set) it is the stored
    /// messages from others after the cursor; otherwise it counts what
    /// arrived while the room was not open on this device. Always 0 while
    /// the room is open.
    pub unread_count: u32,
    /// The newest message, for the list's preview line (including one of
    /// ours still `Sending` or `Failed`).
    #[serde(default)]
    pub last_message: Option<Message>,
    /// This account's read cursor: every message with `sent_at` up to it
    /// is read. `None` when the server keeps no cursors.
    #[serde(default)]
    pub read_up_to: Option<i64>,
    /// How far anyone else has read. One of our `Sent` messages with
    /// `sent_at <= others_read_up_to` has been read.
    #[serde(default)]
    pub others_read_up_to: Option<i64>,
    /// No notifications for this room. Kept on this device.
    #[serde(default)]
    pub muted: bool,
    /// The user asked to see this room as unread (a swipe); cleared when it
    /// is opened or marked read. Kept on this device.
    #[serde(default)]
    pub marked_unread: bool,
}

impl Conversation {
    /// Whether the list should show the unread dot.
    pub fn shows_unread(&self) -> bool {
        self.unread_count > 0 || self.marked_unread
    }

    /// Whether one of our sent messages has been read by someone else.
    pub fn is_read_by_others(&self, message: &Message) -> bool {
        message.status == MessageStatus::Sent
            && self
                .others_read_up_to
                .is_some_and(|up_to| message.sent_at <= up_to)
    }
}

/// One chat message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Chosen by the sender's device and kept by the server, so a retry of
    /// the same message is idempotent and the stream echo of our own message
    /// can be matched to the local bubble.
    pub id: String,
    pub conversation_id: String,
    /// Display name of the author. The local user's own messages carry
    /// [`crate::ChatConfig::user`].
    pub author: String,
    /// The author's account id on the server. Empty for messages from
    /// clients without an account (the frozen Android example, `curl`) and
    /// in stores written before accounts existed.
    #[serde(default)]
    pub author_id: String,
    pub body: String,
    /// Unix milliseconds. Device time while `Sending`/`Failed`, server time
    /// once `Sent`. The server keeps it strictly increasing within a room,
    /// which is what makes it usable as the `since` cursor.
    pub sent_at: i64,
    pub status: MessageStatus,
    /// Server time of its last change (an edit, a deletion, a reaction);
    /// `None` means `sent_at`. Catch-up fetches ask for messages *changed*
    /// after the cursor, so edits to old messages arrive too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
    /// The id of the message this one answers, in the same room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// When its author last edited it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<i64>,
    /// Deleted for everyone: the body is empty and it has no reactions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// Emoji → the account ids that reacted with it, in order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reactions: BTreeMap<String, Vec<String>>,
    /// Files it carries (M3), in order. Their bytes are fetched separately.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::Attachment>,
    /// Relay only: one of our `Queued` messages that its device couldn't
    /// be reached for, left in that device's mailbox to collect. Cleared
    /// once it is `Sent` (or `Failed`). Always false for a chat server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_mailbox: bool,
}

/// The author id of an event line: what changed in a conversation ("Create
/// added Tablet"), written by the host on this device only and never sent.
/// The app shows it as a centred caption, not a bubble; it never counts as
/// unread and never notifies.
pub const EVENT_AUTHOR_ID: &str = "relay:event";

impl Message {
    /// Whether it is an event line ([`EVENT_AUTHOR_ID`]), not a message
    /// someone wrote.
    pub fn is_event(&self) -> bool {
        self.author_id == EVENT_AUTHOR_ID
    }

    /// Server time of the last change: `updated_at`, else `sent_at`.
    pub fn changed_at(&self) -> i64 {
        self.updated_at.unwrap_or(self.sent_at)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    /// Written locally and in the outbox; the server has not confirmed it
    /// yet. While the server cannot be reached it stays here and is sent
    /// when it can, also after the app was killed and launched again.
    #[default]
    Sending,
    /// Handed to a repo that delivers it itself, from a durable queue of
    /// its own (Relay's outbox, for a trusted device): not resent from
    /// this outbox. The repo's stream moves it on to `Sent` once the
    /// other side has it, or `Failed`.
    Queued,
    /// The server has it.
    Sent,
    /// The server refused it (not a network problem, which keeps it
    /// `Sending`). `ChatClient::retry_message` tries again.
    Failed,
}

/// Something the host should render. All events go through one sink per
/// [`crate::ChatClient`]; the host filters by `conversation_id`.
///
/// Every event is emitted after the change it describes is in the store,
/// so re-reading the store never contradicts an event already seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEvent {
    /// A conversation changed: title, preview, unread count, read cursors,
    /// mute or marked-unread; or it is new (created, or first listed).
    ConversationUpdated(Conversation),
    /// A message the host has not been told about yet: someone else's
    /// message from the stream or a catch-up fetch, or the local user's own
    /// message at the moment it is written (status `Sending`).
    MessageReceived(Message),
    /// Someone else's message just counted towards `unread_count` (its room
    /// is not open: it arrived on a watched room's stream or in a refresh's
    /// prefetch), and it was sent after this client started.
    /// Follows its `MessageReceived`. Hosts show a local notification for
    /// it; the history a room catches up on when first watched, and what
    /// arrived while the app was not running, never notify.
    Notify(Message),
    /// A known message changed status (`Sending` → `Sent` / `Failed`, or
    /// `Failed` → `Sending` on retry). `conversation_id` is the message's
    /// room, so a host can update that room without searching the others.
    MessageStatusChanged {
        conversation_id: String,
        id: String,
        status: MessageStatus,
    },
    /// A known message changed content: edited, deleted, or its reactions.
    /// Replace it by id. Never counts as unread and never notifies.
    MessageUpdated(Message),
    /// One of our unsent messages was deleted on this device: remove it.
    MessageRemoved { conversation_id: String, id: String },
    /// The live stream for a conversation is open. Emitted again after every
    /// reconnect.
    StreamConnected { conversation_id: String },
    /// The live stream closed, or could not be opened. `reason` is a
    /// diagnostic, not UI copy. With `will_retry` the client keeps trying
    /// (with backoff) and a `StreamConnected` follows when it succeeds;
    /// without it the subscription is over (unsubscribed, shut down, or the
    /// room does not exist) and no more stream events arrive for it.
    StreamDisconnected {
        conversation_id: String,
        reason: String,
        will_retry: bool,
    },
}

/// Every error a chat command returns. `reason`/`detail` fields are
/// diagnostics, not UI copy. Field names avoid `message`, which clashes
/// with `Throwable.message` in the Kotlin bindings.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum ChatError {
    /// The server could not be reached, the connection broke, or it timed out.
    #[error("network error: {reason}")]
    Network { reason: String },
    /// The server's TLS certificate was rejected (expired, untrusted, wrong
    /// host). Not retried as a network blip would be worth: the server or
    /// the URL has to change.
    #[error("certificate rejected: {reason}")]
    Certificate { reason: String },
    /// The server answered with a non-2xx status (other than 404 on a room).
    #[error("server returned HTTP {status}: {reason}")]
    Http { status: u16, reason: String },
    /// The server's answer was not what this build expects.
    #[error("protocol error: {reason}")]
    Protocol { reason: String },
    /// The command was abandoned before it took effect. Not a failure.
    #[error("operation was cancelled")]
    Cancelled,
    #[error("conversation not found: {conversation_id}")]
    NotFound { conversation_id: String },
    /// This host cannot do what was asked (no transport in this build, or a
    /// transport that is not set up on this platform).
    #[error("not supported on this host: {detail}")]
    UnsupportedOnHost { detail: String },
    /// The caller passed something unusable. Nothing was sent and nothing
    /// was kept: the composer can give the text back.
    #[error("invalid input: {reason}")]
    InvalidInput { reason: String },
    /// The message was kept on this device and marked `Failed`, but it
    /// couldn't go for a reason that a retry won't fix by itself (one of
    /// its files is no longer on this device). Unlike `InvalidInput`,
    /// something was kept: the conversation shows it as not sent.
    #[error("not sent: {reason}")]
    NotSent { reason: String },
    /// The client was shut down; it accepts no more commands.
    #[error("the chat client has been shut down")]
    ShutDown,
    /// The server rejected the account token (HTTP 401): the account was
    /// removed, or this is a different server. Sign in again.
    #[error("not signed in: {reason}")]
    Unauthorized { reason: String },
}

impl ChatError {
    pub(crate) fn protocol(reason: impl ToString) -> Self {
        Self::Protocol {
            reason: reason.to_string(),
        }
    }

    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidInput {
            reason: reason.into(),
        }
    }

    /// Network-class errors are the ones worth retrying later.
    pub fn is_network(&self) -> bool {
        matches!(self, Self::Network { .. })
    }

    /// Whether a send that failed this way stays in the outbox to be tried
    /// again later: the server could not be reached, or had a problem of
    /// its own (5xx).
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Network { .. } => true,
            Self::Http { status, .. } => *status >= 500,
            _ => false,
        }
    }
}

impl From<NetError> for ChatError {
    fn from(error: NetError) -> Self {
        match error {
            NetError::Unavailable => ChatError::UnsupportedOnHost {
                detail: "no HTTP transport in this build".into(),
            },
            NetError::InvalidRequest { reason } => ChatError::InvalidInput { reason },
            NetError::Certificate { reason } => ChatError::Certificate { reason },
            NetError::TlsNotInitialised { reason } => {
                ChatError::UnsupportedOnHost { detail: reason }
            }
            NetError::Offline { reason } | NetError::Transport { reason } => {
                ChatError::Network { reason }
            }
            NetError::Timeout => ChatError::Network {
                reason: "request timed out".into(),
            },
            NetError::Cancelled => ChatError::Cancelled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_errors_map_onto_chat_errors() {
        assert!(matches!(
            ChatError::from(NetError::Unavailable),
            ChatError::UnsupportedOnHost { .. }
        ));
        assert!(ChatError::from(NetError::Timeout).is_network());
        assert!(ChatError::from(NetError::Offline { reason: "x".into() }).is_network());
        assert!(ChatError::from(NetError::Transport {
            reason: "tls".into()
        })
        .is_network());
        assert_eq!(ChatError::from(NetError::Cancelled), ChatError::Cancelled);
        let cert = ChatError::from(NetError::Certificate {
            reason: "expired".into(),
        });
        assert!(matches!(cert, ChatError::Certificate { .. }));
        assert!(!cert.is_network());
        assert!(matches!(
            ChatError::from(NetError::TlsNotInitialised {
                reason: "call ForgeAndroid.init".into()
            }),
            ChatError::UnsupportedOnHost { .. }
        ));
        assert!(matches!(
            ChatError::from(NetError::InvalidRequest { reason: "u".into() }),
            ChatError::InvalidInput { .. }
        ));
    }

    #[test]
    fn status_serialises_as_snake_case() {
        assert_eq!(
            serde_json::to_string(&MessageStatus::Sending).unwrap(),
            "\"sending\""
        );
    }
}
