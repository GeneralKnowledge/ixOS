//! Messages between trusted devices on chat-core (Relay M1 stage 4,
//! examples/relay/docs/relay-chat-merge.md step 3).
//!
//! Each trusted device is one conversation, `device:<endpoint id>`, on
//! chat-core's engine, so the Chats screens, the store, search and the
//! outbox are the ones server conversations use. What a server does for a
//! server conversation, this device does for itself:
//!
//! - **The log** ([`PeerLog`]) is the conversation's truth on this device:
//!   every message sent to the device and received from it, rows of
//!   Relay's database (`store`), saved in the same transaction as the
//!   delivery they go with. chat-core's store is a cache of it, as it is of
//!   a server, so a damaged store that chat-core sets aside loses nothing. The log stamps each message as it enters, strictly
//!   increasing, which is the order both sides show and the `since` cursor
//!   catch-up reads by.
//! - **The repo** ([`PeerRepo`]) is the conversation's `ChatRepo`. Posting a
//!   message adds it to the log as `Queued` and puts it in Relay's outbox
//!   ([`crate::outbox`]), with the files for the same device, so chat-core's
//!   own outbox only hands it over. The outbox sends it over
//!   `relay/device/1` when the device is reached, and the log marks it
//!   `Sent`, or `Failed` (sending it again queues it again).
//! - **Exactly once.** The receiver adds a message to its log, then
//!   answers. A message id it already has is answered without adding it
//!   again, so a retry whose answer was lost never shows twice.
//! - Messages and files to one device keep their order: the outbox sends
//!   oldest first and stops at the first that waits, per device, so a
//!   device that is away holds up only what is for it.
//! - **Files are attachments.** Files sent to a device (Send Files) are a
//!   message `file-<delivery id>` with one attachment, on both sides,
//!   whose id is the BLAKE3 hash of what was sent (a folder's collection,
//!   typed [`FOLDER_MIME`]), the hash iroh-blobs verified it by. The bytes travel by the outbox and iroh-blobs as
//!   before; the log keeps where each attachment is on this device (the
//!   saved file on the receiver, the file that was sent on the sender).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use chat_core::{
    Attachment, ChatError, ChatRepo, Message, MessageStatus, OutgoingMessage, RemoteConversation,
    RemoteEvent, RemoteStream,
};
use forge_net::CancelHandle;
use forge_runtime::lock;
use serde::{Deserialize, Serialize};

use forge_storage::rusqlite::Connection;

use crate::model::RelayError;
use crate::store::{self, Store};
use crate::RelayCore;

/// The conversation id of the trusted device `endpoint_id`.
/// The author of this device's own messages in every device conversation.
/// A local label, never sent: a message's sender is the connection's
/// endpoint id. It isn't the endpoint id itself, so history stays this
/// device's own across a new key (a restore from backup is a new
/// identity, P4).
pub const ME: &str = "relay:me";

pub fn device_conversation(endpoint_id: &str) -> String {
    format!("{PREFIX}{endpoint_id}")
}

/// The trusted device a conversation id names, if it names one.
pub fn conversation_device(conversation_id: &str) -> Option<&str> {
    conversation_id.strip_prefix(PREFIX)
}

const PREFIX: &str = "device:";
/// The type of a folder sent as one attachment.
pub const FOLDER_MIME: &str = "inode/directory";

/// The message id of the files in delivery `delivery` (hex), on both sides.
pub(crate) fn files_message_id(delivery: &str) -> String {
    format!("file-{delivery}")
}

/// The attachment of a files delivery whose content has BLAKE3 hash
/// `content` (hex; a folder's is its collection's): the hash is its id,
/// the same on both sides whether or not the file is still here, and
/// nothing needs reading to make it. A folder (several items arrive as
/// one) has type [`FOLDER_MIME`].
pub(crate) fn files_attachment(content: &str, folder: bool, name: &str, size: u64) -> Attachment {
    Attachment {
        id: content.to_string(),
        name: name.to_string(),
        mime: if folder {
            FOLDER_MIME.to_string()
        } else {
            mime_for(name).to_string()
        },
        size,
    }
}

/// A file's type from its name, for how Chats shows it.
/// Whether the file at `path` is the content attachment `id` names: its
/// BLAKE3 hash, in hex.
fn is_content(path: &Path, id: &str) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(file).is_ok() && hasher.finalize().to_hex().as_str() == id
}

fn mime_for(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" | "md" => "text/plain",
        "m4a" => "audio/mp4",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}
/// The JSON logs' version, before they moved into the database.
pub(crate) const LOG_VERSION: u32 = 1;
/// How often a quiet stream wakes to see if it was cancelled.
const QUIET: Duration = Duration::from_millis(250);
/// How often a quiet stream says it is still there.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// The largest file we send that the conversation keeps a copy of: what
/// chat-core keeps of an attachment.
const KEEP_UP_TO: u64 = chat_core::MAX_ATTACHMENT_BYTES;
/// Longest message id accepted from another device.
pub(crate) const MAX_ID_CHARS: usize = 100;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct LogFile {
    #[serde(default)]
    pub messages: Vec<Message>,
    /// The newest stamp given, so stamps only ever increase.
    #[serde(default)]
    pub last_at: i64,
    /// Where each attachment is on this device, by attachment id.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

/// Device conversation `endpoint_id`'s id, if `endpoint_id` can be one
/// (endpoint ids are hex; anything else never names a conversation).
///
/// A group's conversation id (`group:<id>`) is its own key: group
/// conversations keep their messages the same way ([`crate::group`]).
fn checked(endpoint_id: &str) -> Result<String, RelayError> {
    if crate::group::conversation_group(endpoint_id).is_some() {
        return Ok(endpoint_id.to_string());
    }
    if endpoint_id.is_empty() || !endpoint_id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(RelayError::UnknownPeer {
            id: endpoint_id.into(),
        });
    }
    Ok(device_conversation(endpoint_id))
}

/// Changes to device conversations inside one transaction of Relay's
/// database ([`crate::State::change_with`]): they are saved with the
/// record's change, or not at all, and listeners hear of them once the
/// transaction is committed.
pub(crate) struct Conversations<'a> {
    c: &'a Connection,
    changed: Vec<(String, Message)>,
}

impl<'a> Conversations<'a> {
    pub fn new(c: &'a Connection) -> Self {
        Self {
            c,
            changed: Vec::new(),
        }
    }

    /// The transaction's connection, for tables beside the messages.
    pub fn connection(&self) -> &Connection {
        self.c
    }

    /// What changed, by device, for the listeners.
    pub fn changed(self) -> Vec<(String, Message)> {
        self.changed
    }

    pub fn get(&self, endpoint_id: &str, id: &str) -> Result<Option<Message>, RelayError> {
        store::message(self.c, &checked(endpoint_id)?, id)
    }

    /// Our messages to `endpoint_id` still waiting in the outbox.
    pub fn queued(&self, endpoint_id: &str) -> Result<Vec<Message>, RelayError> {
        store::queued(self.c, &checked(endpoint_id)?)
    }

    /// Adds `message` to `endpoint_id`'s conversation (see [`store::add`]).
    pub fn add(&mut self, endpoint_id: &str, message: Message) -> Result<Message, RelayError> {
        let (message, added) = store::add(self.c, &checked(endpoint_id)?, message)?;
        if added {
            self.changed
                .push((endpoint_id.to_string(), message.clone()));
        }
        Ok(message)
    }

    /// Adds `message` after keeping where its attachment is on this
    /// device, when it is here.
    pub fn add_files(
        &mut self,
        endpoint_id: &str,
        message: Message,
        path: Option<&Path>,
    ) -> Result<Message, RelayError> {
        if let (Some(a), Some(path)) = (message.attachments.first(), path) {
            store::set_file(self.c, &checked(endpoint_id)?, &a.id, path)?;
        }
        self.add(endpoint_id, message)
    }

    /// Moves one of our messages on (see [`store::set_status`]).
    pub fn set_status(
        &mut self,
        endpoint_id: &str,
        id: &str,
        status: MessageStatus,
    ) -> Result<(), RelayError> {
        if let Some(m) = store::set_status(self.c, &checked(endpoint_id)?, id, status)? {
            self.changed.push((endpoint_id.to_string(), m));
        }
        Ok(())
    }

    /// Marks one of our queued messages as left in its device's mailbox
    /// (see [`store::set_in_mailbox`]).
    pub fn set_in_mailbox(&mut self, endpoint_id: &str, id: &str) -> Result<(), RelayError> {
        if let Some(m) = store::set_in_mailbox(self.c, &checked(endpoint_id)?, id)? {
            self.changed.push((endpoint_id.to_string(), m));
        }
        Ok(())
    }

    /// Gives this device's own messages, authored `from` by an older build,
    /// the author [`ME`] (see [`store::reauthor`]).
    pub fn reauthor_own(&mut self, from: &str) -> Result<(), RelayError> {
        for (conversation, m) in store::reauthor(self.c, from, ME)? {
            if let Some(endpoint) = conversation_device(&conversation) {
                self.changed.push((endpoint.to_string(), m));
            }
        }
        Ok(())
    }

    /// Adds a message moved from elsewhere (see [`store::import`]).
    pub fn import(
        &mut self,
        endpoint_id: &str,
        message: Message,
        path: Option<&Path>,
    ) -> Result<(), RelayError> {
        if let Some(m) = store::import(self.c, &checked(endpoint_id)?, message, path)? {
            self.changed.push((endpoint_id.to_string(), m));
        }
        Ok(())
    }
}

/// One device conversation on this device: its messages are rows of
/// Relay's database, read by query.
pub struct PeerLog {
    conversation_id: String,
    endpoint_id: String,
    /// `devices/<endpoint id>`: copies of files we send ([`Self::keep`]).
    dir: PathBuf,
    logs: Arc<PeerLogsInner>,
}

impl PeerLog {
    /// `devices/<endpoint id>`: where this conversation's copies of files
    /// are kept.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    fn store(&self) -> &Store {
        &self.logs.store
    }

    /// Reads fail rather than leave a message out: a damaged row is a
    /// storage problem the person hears about, not a gap in the history.
    pub fn get(&self, id: &str) -> Result<Option<Message>, RelayError> {
        self.store()
            .read(|c| store::message(c, &self.conversation_id, id))
    }

    /// Messages changed after `since` (all without it), oldest first.
    pub fn since(&self, since: Option<i64>) -> Result<Vec<Message>, RelayError> {
        self.store()
            .read(|c| store::since(c, &self.conversation_id, since))
    }

    pub fn last(&self) -> Result<Option<Message>, RelayError> {
        self.store().read(|c| store::last(c, &self.conversation_id))
    }

    /// Our messages still waiting in the outbox.
    pub fn queued(&self) -> Result<Vec<Message>, RelayError> {
        self.store()
            .read(|c| store::queued(c, &self.conversation_id))
    }

    /// Changes this conversation in a transaction of its own.
    fn change<T>(
        &self,
        edit: impl FnOnce(&mut Conversations<'_>) -> Result<T, RelayError>,
    ) -> Result<T, RelayError> {
        let (value, changed) = self.store().write(|c| {
            let mut conversations = Conversations::new(c);
            let value = edit(&mut conversations)?;
            Ok((value, conversations.changed()))
        })?;
        self.logs.notify(changed);
        Ok(value)
    }

    /// Adds `message`, stamped now, unless one with its id is here: then
    /// that one is returned and nothing changes. It is `Sent` unless it is
    /// one of ours `Queued` in the outbox.
    pub fn add(&self, message: Message) -> Result<Message, RelayError> {
        self.change(|c| c.add(&self.endpoint_id, message))
    }

    /// Moves one of our messages on: `Sent` once the device has it,
    /// `Failed` when it can't be delivered, `Queued` when it is sent
    /// again. Its change is stamped, so catch-up after `since` sees it.
    pub fn set_status(&self, id: &str, status: MessageStatus) -> Result<(), RelayError> {
        self.change(|c| c.set_status(&self.endpoint_id, id, status))
    }

    /// A copy of a file we send, kept with the conversation so it still
    /// opens here after the picked file is gone (as chat-core keeps what
    /// it sends). Only up to [`KEEP_UP_TO`]; a larger file is opened where
    /// it was, while it is there.
    pub fn keep(&self, file: &Path, id: &str) -> Option<PathBuf> {
        let size = std::fs::metadata(file).ok()?.len();
        if size > KEEP_UP_TO || !chat_core::is_attachment_id(id) {
            return None;
        }
        let kept = self.dir.join("files").join(id);
        // One kept before (the same file sent again) is used only if it is
        // still what `id` names; otherwise it is copied again.
        if kept.exists() {
            if is_content(&kept, id) {
                return Some(kept);
            }
            let _ = std::fs::remove_file(&kept);
        }
        std::fs::create_dir_all(kept.parent()?).ok()?;
        let partial = kept.with_extension("partial");
        std::fs::copy(file, &partial).ok()?;
        // The file may have changed since it was sent: a copy that isn't
        // what `id` names isn't kept, so this device never shows other
        // bytes than the ones that went.
        if !is_content(&partial, id) {
            let _ = std::fs::remove_file(&partial);
            return None;
        }
        std::fs::rename(&partial, &kept).ok()?;
        Some(kept)
    }

    /// Where this device opens a file we send as attachment `id`: the
    /// copy [`keep`](Self::keep) makes, or for a larger one the picked
    /// file itself, but only if its bytes are what `id` names now (it may
    /// have changed since it was imported). None when they aren't, or for
    /// a folder, which isn't checked here: then it doesn't open here,
    /// rather than open as other bytes than the ones that went.
    pub(crate) fn sent_copy(&self, file: &Path, id: &str) -> Option<PathBuf> {
        if !file.is_file() {
            return None;
        }
        self.keep(file, id)
            .or_else(|| is_content(file, id).then(|| file.to_path_buf()))
    }

    /// Where attachment `id` is on this device, if it is still there.
    pub fn file(&self, id: &str) -> Option<PathBuf> {
        let path = self
            .store()
            .read(|c| store::file(c, &self.conversation_id, id))?;
        path.exists().then_some(path)
    }

    /// A stream of what changes in this conversation, until `cancel`.
    pub(crate) fn stream(&self, cancel: &CancelHandle) -> Result<Box<dyn RemoteStream>, ChatError> {
        if cancel.is_cancelled() {
            return Err(ChatError::Cancelled);
        }
        Ok(Box::new(LogStream {
            rx: self.listen(),
            cancel: cancel.clone(),
            quiet_for: Duration::ZERO,
        }))
    }

    fn listen(&self) -> mpsc::Receiver<Message> {
        let (tx, rx) = mpsc::channel();
        lock(&self.logs.listeners)
            .entry(self.endpoint_id.clone())
            .or_default()
            .push(tx);
        rx
    }
}

struct PeerLogsInner {
    dir: PathBuf,
    store: Arc<Store>,
    /// Open streams, by device.
    listeners: Mutex<HashMap<String, Vec<mpsc::Sender<Message>>>>,
}

impl PeerLogsInner {
    fn notify(&self, changed: Vec<(String, Message)>) {
        if changed.is_empty() {
            return;
        }
        let mut listeners = lock(&self.listeners);
        for (endpoint_id, message) in changed {
            if let Some(list) = listeners.get_mut(&endpoint_id) {
                list.retain(|l| l.send(message.clone()).is_ok());
            }
        }
    }
}

/// Every device conversation, in Relay's database.
#[derive(Clone)]
pub(crate) struct PeerLogs {
    inner: Arc<PeerLogsInner>,
}

impl PeerLogs {
    /// Conversations in `store`; copies of files we send go in `dir`.
    pub fn new(dir: PathBuf, store: Arc<Store>) -> Self {
        Self {
            inner: Arc::new(PeerLogsInner {
                dir,
                store,
                listeners: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn get(&self, endpoint_id: &str) -> Result<PeerLog, RelayError> {
        Ok(PeerLog {
            conversation_id: checked(endpoint_id)?,
            endpoint_id: endpoint_id.to_string(),
            dir: self.inner.dir.join(endpoint_id),
            logs: Arc::clone(&self.inner),
        })
    }

    pub(crate) fn store(&self) -> &Store {
        &self.inner.store
    }

    /// Tells open streams what a committed transaction changed.
    pub fn notify(&self, changed: Vec<(String, Message)>) {
        self.inner.notify(changed);
    }
}

/// A message as it crosses `relay/device/1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerMessage {
    pub id: String,
    pub body: String,
    pub reply_to: Option<String>,
}

/// The `ChatRepo` of one trusted device's conversation.
pub struct PeerRepo {
    relay: Weak<RelayCore>,
    endpoint_id: String,
    log: PeerLog,
}

impl PeerRepo {
    pub(crate) fn new(relay: &Arc<RelayCore>, endpoint_id: &str) -> Result<Self, RelayError> {
        Ok(Self {
            relay: Arc::downgrade(relay),
            endpoint_id: endpoint_id.to_string(),
            log: relay.peer_logs.get(endpoint_id)?,
        })
    }

    fn relay(&self) -> Result<Arc<RelayCore>, ChatError> {
        self.relay.upgrade().ok_or(ChatError::ShutDown)
    }

    fn check(&self, conversation_id: &str) -> Result<(), ChatError> {
        if conversation_id == self.log.conversation_id {
            Ok(())
        } else {
            Err(ChatError::NotFound {
                conversation_id: conversation_id.into(),
            })
        }
    }
}

/// What a failed delivery means to chat-core: a device that wasn't
/// reached is a network error (the message waits in the outbox); one that
/// refused it is not (the message fails, and the person can retry).
pub(crate) fn chat_error(err: RelayError) -> ChatError {
    match err {
        RelayError::Unreachable { reason } | RelayError::Connection { reason } => {
            ChatError::Network { reason }
        }
        RelayError::Stopped { .. } => ChatError::Network {
            reason: "Relay stopped".into(),
        },
        RelayError::Refused => ChatError::Http {
            status: 403,
            reason: "the other device doesn't trust this one".into(),
        },
        RelayError::Declined { reason } => ChatError::Http {
            status: 403,
            reason,
        },
        RelayError::UnknownPeer { .. } => ChatError::Http {
            status: 403,
            reason: "no longer trusted".into(),
        },
        other => ChatError::Protocol {
            reason: other.to_string(),
        },
    }
}

impl ChatRepo for PeerRepo {
    fn list_conversations(&self) -> Result<Vec<RemoteConversation>, ChatError> {
        let relay = self.relay()?;
        let title = relay
            .record
            .get()
            .devices
            .get(&self.endpoint_id)
            .map(|d| d.shown_name().to_string())
            .unwrap_or_else(|| "Device".into());
        let last = self.log.last().map_err(chat_error)?;
        Ok(vec![RemoteConversation {
            id: self.log.conversation_id.clone(),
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
                detail: "files go to a device from its Send Files".into(),
            });
        }
        // Handed to Relay's outbox, which delivers it: chat-core's own
        // outbox doesn't send it again.
        let relay = self.relay()?;
        let queued = forge_runtime::block_on(relay.queue_message(
            &self.endpoint_id,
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

    /// A device attachment opens from where it is on this device
    /// (`ChatCore::attachment_file` finds it), so a download is asked for
    /// only when it is gone: there is nowhere else to get it from yet.
    fn download_attachment(&self, _id: &str, _destination: &Path) -> Result<(), ChatError> {
        Err(ChatError::InvalidInput {
            reason: "the file is no longer on this device".into(),
        })
    }
}

/// The `relay` command's and the app's side of device files.
impl RelayCore {
    /// Where attachment `attachment_id` of `endpoint_id`'s conversation is
    /// on this device (a file or a folder), if it is still there.
    pub fn device_file(&self, endpoint_id: &str, attachment_id: &str) -> Option<String> {
        let log = self.peer_logs.get(endpoint_id).ok()?;
        Some(log.file(attachment_id)?.to_string_lossy().into_owned())
    }

    /// [`device_file`](Self::device_file) in whichever listed device's
    /// conversation, or group's, has it.
    pub fn device_attachment(&self, attachment_id: &str) -> Option<String> {
        let record = self.record.get();
        let listed: Vec<String> = record
            .devices
            .listed()
            .map(|d| d.endpoint_id.clone())
            .chain(
                record
                    .groups
                    .iter()
                    .map(|g| crate::group::group_conversation(&g.id)),
            )
            .collect();
        drop(record);
        listed
            .iter()
            .find_map(|id| self.device_file(id, attachment_id))
    }
}

struct LogStream {
    rx: mpsc::Receiver<Message>,
    cancel: CancelHandle,
    quiet_for: Duration,
}

impl RemoteStream for LogStream {
    fn next_event(&mut self) -> Option<Result<RemoteEvent, ChatError>> {
        loop {
            if self.cancel.is_cancelled() {
                return Some(Err(ChatError::Cancelled));
            }
            match self.rx.recv_timeout(QUIET) {
                Ok(message) => {
                    self.quiet_for = Duration::ZERO;
                    return Some(Ok(RemoteEvent::Message(message)));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.quiet_for += QUIET;
                    if self.quiet_for >= HEARTBEAT {
                        self.quiet_for = Duration::ZERO;
                        return Some(Ok(RemoteEvent::Heartbeat));
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

/// The `relay` command's side of device conversations. The app's
/// messages reach the same outbox through chat-core (`ChatCore::use_relay`).
impl RelayCore {
    /// The conversation with a trusted device, oldest first.
    pub fn device_messages(&self, endpoint_id: &str) -> Result<Vec<Message>, RelayError> {
        self.peer_logs.get(endpoint_id)?.since(None)
    }

    /// What changed in a device's conversation after `since`, a change
    /// stamp of this device's (`Message::changed_at`): new messages,
    /// including ones collected late from the mailbox, and status changes
    /// of ours. Oldest first.
    pub fn device_messages_since(
        &self,
        endpoint_id: &str,
        since: i64,
    ) -> Result<Vec<Message>, RelayError> {
        self.peer_logs.get(endpoint_id)?.since(Some(since))
    }

    /// Sends `text` to a trusted device's conversation, through the outbox,
    /// and waits for the first attempt: the message comes back `Sent`, or
    /// `Queued` when the device wasn't reached (it goes when it is). A
    /// refusal is an error.
    pub async fn send_device_message(
        &self,
        endpoint_id: &str,
        text: String,
    ) -> Result<Message, RelayError> {
        let body = crate::model::clean_note(&text)?;
        let me = self.identity();
        let message = Message {
            id: crate::hex::hex(&crate::outbox::new_id()),
            author: me.name,
            author_id: ME.into(),
            body,
            ..Message::default()
        };
        let (queued, first) = self.queue_message(endpoint_id, message).await?;
        first.await.unwrap_or(Ok(()))?;
        Ok(self
            .peer_logs
            .get(endpoint_id)?
            .get(&queued.id)?
            .unwrap_or(queued))
    }
}

/// Try Again on a photo or file in a device conversation
/// (`ChatCore::retry_message`).
impl RelayCore {
    /// Sends our files message `message_id` to `endpoint_id` again after
    /// it failed: it is Queued again, with its content back in the blob
    /// store ([`restore_attachment`](RelayCore::restore_attachment)), under
    /// the delivery id it had, which its message id is made of on both
    /// sides, so the device keeps it once. One that isn't Failed comes
    /// back as it is.
    pub(crate) async fn retry_device_files(
        &self,
        endpoint_id: &str,
        message_id: &str,
    ) -> Result<Message, RelayError> {
        let log = self.peer_logs.get(endpoint_id)?;
        let message = log.get(message_id)?.ok_or_else(|| RelayError::File {
            reason: "that message is no longer here".into(),
        })?;
        let (Some(delivery), [attachment], true) = (
            files_delivery(message_id),
            message.attachments.as_slice(),
            message.author_id == ME,
        ) else {
            return Err(RelayError::File {
                reason: "only our own files can be sent again".into(),
            });
        };
        if message.status != MessageStatus::Failed {
            return Ok(message);
        }
        self.trusted(endpoint_id)?;
        let offer = self
            .restore_attachment(endpoint_id, attachment, &[delivery])
            .await?;
        let file = log.file(&attachment.id);
        let item = crate::record::SavedItem::File {
            name: attachment.name.clone(),
            size: attachment.size,
            file: file.map(|p| p.to_string_lossy().into_owned()),
        };
        let payload = crate::outbox::Payload::files(&offer);
        let (to, id) = (endpoint_id.to_string(), message_id.to_string());
        let queued = self
            .rt
            .command("retry-files", move |state| {
                state.change_with(|r, c| {
                    let trusted = r
                        .devices
                        .get(&to)
                        .is_some_and(|d| d.trust == crate::trust::SavedTrust::Trusted);
                    if !trusted {
                        return Err(RelayError::UnknownPeer { id: to });
                    }
                    let found = c.get(&to, &id)?.ok_or_else(|| RelayError::File {
                        reason: "that message is no longer here".into(),
                    })?;
                    // Sent again meanwhile: on its way already.
                    if found.status != MessageStatus::Failed
                        || r.delivery(&crate::hex::hex(&delivery)).is_some()
                    {
                        return Ok((found, false));
                    }
                    c.set_status(&to, &id, MessageStatus::Queued)?;
                    r.queue(&delivery, &to, item, payload, forge_runtime::now_ms());
                    Ok((c.get(&to, &id)?.unwrap_or(found), true))
                })
            })
            .await;
        if let Ok((message, true)) = queued {
            self.wake(endpoint_id);
            return Ok(message);
        }
        // Nothing was queued: the content's tag can go, unless another
        // retry meanwhile queued the same delivery, which holds it.
        let pending = self
            .record
            .get()
            .delivery(&crate::hex::hex(&delivery))
            .is_some();
        if !pending {
            self.let_go_tags(&[delivery]).await;
        }
        queued.map(|(message, _)| message)
    }
}

/// The delivery id a files message's id is made of
/// ([`files_message_id`]).
fn files_delivery(message_id: &str) -> Option<[u8; 16]> {
    let hex = message_id.strip_prefix("file-")?;
    crate::hex::unhex(hex)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_files_message_id_gives_back_its_delivery() {
        let delivery = crate::outbox::new_id();
        let id = files_message_id(&crate::hex::hex(&delivery));
        assert_eq!(files_delivery(&id), Some(delivery));
        assert_eq!(files_delivery("file-zz"), None);
        assert_eq!(files_delivery("file-abcd"), None, "too short");
        assert_eq!(files_delivery(&crate::hex::hex(&delivery)), None);
    }

    fn logs(dir: &Path) -> PeerLogs {
        PeerLogs::new(dir.to_path_buf(), Arc::new(Store::in_memory()))
    }

    #[test]
    fn the_log_stamps_in_order_and_adds_each_id_once() {
        let dir = tempfile::tempdir().unwrap();
        let logs = logs(dir.path());
        let log = logs.get("abc123").unwrap();
        let rx = log.listen();
        let message = |id: &str| Message {
            id: id.into(),
            body: id.into(),
            ..Message::default()
        };
        let a = log.add(message("a")).unwrap();
        let b = log.add(message("b")).unwrap();
        assert!(b.sent_at > a.sent_at);
        assert_eq!(a.conversation_id, "device:abc123");
        assert_eq!(a.status, MessageStatus::Sent);
        let again = log.add(message("a")).unwrap();
        assert_eq!(again, a);
        assert_eq!(log.since(None).unwrap().len(), 2);
        assert_eq!(log.since(Some(a.sent_at)).unwrap(), vec![b.clone()]);
        assert_eq!(rx.try_iter().count(), 2, "one event per new message");
        // Another device's stream hears nothing of it.
        assert!(logs.get("../x").is_err());
    }

    /// The kept copy of a file we send is what its attachment id names:
    /// a file that changed after it was sent isn't kept as it.
    #[test]
    fn a_kept_copy_is_the_content_that_was_sent() {
        let dir = tempfile::tempdir().unwrap();
        let logs = logs(dir.path());
        let log = logs.get("abc123").unwrap();
        let file = dir.path().join("beach.jpg");
        std::fs::write(&file, b"as sent").unwrap();
        let sent = blake3::hash(b"as sent").to_hex().to_string();
        std::fs::write(&file, b"changed since").unwrap();
        assert_eq!(log.keep(&file, &sent), None);
        std::fs::write(&file, b"as sent").unwrap();
        // Nothing other was left under its id: the copy now is the one.
        let kept = log.keep(&file, &sent).unwrap();
        assert_eq!(std::fs::read(kept).unwrap(), b"as sent");
    }

    /// A copy kept before that isn't what its id names (changed on disk)
    /// isn't trusted: it is copied again from the file, or not kept.
    #[test]
    fn a_kept_copy_with_other_bytes_isnt_used() {
        let dir = tempfile::tempdir().unwrap();
        let logs = logs(dir.path());
        let log = logs.get("abc123").unwrap();
        let file = dir.path().join("beach.jpg");
        std::fs::write(&file, b"as sent").unwrap();
        let sent = blake3::hash(b"as sent").to_hex().to_string();
        let kept = log.keep(&file, &sent).unwrap();
        std::fs::write(&kept, b"spoiled").unwrap();
        // Copied again from the file, which is still what was sent.
        let again = log.keep(&file, &sent).unwrap();
        assert_eq!(std::fs::read(&again).unwrap(), b"as sent");
        // Spoiled again, and the file changed too: nothing is kept.
        std::fs::write(&kept, b"spoiled").unwrap();
        std::fs::write(&file, b"changed since").unwrap();
        assert_eq!(log.keep(&file, &sent), None);
        assert!(!kept.exists());
        assert_eq!(log.sent_copy(&file, &sent), None);
    }

    /// A file too large to keep opens where it was picked only while it
    /// is still the bytes that went; a folder isn't checked, so it isn't
    /// given at all.
    #[test]
    fn a_large_sent_file_opens_where_it_is_only_while_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let logs = logs(dir.path());
        let log = logs.get("abc123").unwrap();
        let file = dir.path().join("film.mov");
        let large = std::fs::File::create(&file).unwrap();
        large.set_len(KEEP_UP_TO + 1).unwrap();
        drop(large);
        let sent = {
            let mut hasher = blake3::Hasher::new();
            hasher
                .update_reader(std::fs::File::open(&file).unwrap())
                .unwrap();
            hasher.finalize().to_hex().to_string()
        };
        assert_eq!(log.keep(&file, &sent), None);
        assert_eq!(log.sent_copy(&file, &sent), Some(file.clone()));
        // Changed after it was imported: not given under the id.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_len(KEEP_UP_TO + 2)
            .unwrap();
        assert_eq!(log.sent_copy(&file, &sent), None);
        let folder = dir.path().join("trip");
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(log.sent_copy(&folder, &sent), None);
    }

    #[test]
    fn a_queued_message_moves_on_with_a_new_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let logs = logs(dir.path());
        let log = logs.get("abc123").unwrap();
        let queued = log
            .add(Message {
                id: "q".into(),
                body: "hi".into(),
                status: MessageStatus::Queued,
                ..Message::default()
            })
            .unwrap();
        assert_eq!(queued.status, MessageStatus::Queued);
        assert_eq!(log.queued().unwrap().len(), 1);
        let rx = log.listen();
        log.set_status("q", MessageStatus::Sent).unwrap();
        let sent = log.get("q").unwrap().unwrap();
        assert_eq!(sent.status, MessageStatus::Sent);
        assert!(
            sent.changed_at() > queued.sent_at,
            "catch-up sees the change"
        );
        assert_eq!(log.since(Some(queued.sent_at)).unwrap(), vec![sent.clone()]);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![sent]);
        assert!(log.queued().unwrap().is_empty());
        log.set_status("missing", MessageStatus::Sent).unwrap();
    }

    #[test]
    fn only_a_device_that_wasnt_reached_keeps_a_message_waiting() {
        let unreachable = chat_error(RelayError::Unreachable { reason: "x".into() });
        assert!(unreachable.is_transient());
        assert!(!chat_error(RelayError::Refused).is_transient());
        assert!(!chat_error(RelayError::Declined { reason: "x".into() }).is_transient());
        assert_eq!(conversation_device(&device_conversation("ab")), Some("ab"));
        assert_eq!(conversation_device("room-1"), None);
    }
}
