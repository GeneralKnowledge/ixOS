@preconcurrency import RelayFFI
import ForgeAppKit
import ForgeKit
import Foundation
import Observation

// The Rust core runs on forge-app's runtime (`export_runtime!`), so ForgeKit
// hosts it: one core per process, the lifecycle, shutdown. The chat's own
// events are a second stream (`chatEvents()`).
extension ChatCore: ForgeCore {}

extension ChatError: ForgeKindedError {
    public var forgeKind: ErrorKind { chatErrorKind(error: self) }
}

/// The host for Chat's core. `keychain` keeps the account in the Keychain
/// (the app); otherwise it is kept in memory (tests, UI test data).
@MainActor
public func makeChatHost(storageDirectory: String? = nil, useKeychain: Bool? = nil) -> ForgeHost<ChatCore> {
    let testData = storageDirectory == nil && ChatModel.usesTestData
    return ForgeHost(
        environment: {
            // UI tests (`forge ui run`, forge.toml [ui_test]) start on a
            // throwaway store and an account kept only in memory, so they
            // never touch the person's account or chats.
            let directory =
                try storageDirectory
                ?? (testData ? ChatModel.temporaryDirectory() : ChatModel.applicationSupportDirectory())
            return ForgeEnvironment(dataDirectory: directory, cachesDirectory: directory)
        },
        open: { environment in
            let keychain = !testData && (useKeychain ?? nativeServicesInstalled())
            if keychain {
                return try ChatCore(storageDirectory: environment.dataDirectory)
            }
            return try ChatCore.withMemoryCredentials(storageDirectory: environment.dataDirectory)
        }
    )
}

/// Longest message text, in Unicode scalars, from Rust (chat-core's
/// `MAX_BODY_CHARS`): the composer says so before Rust would refuse it.
public let MAX_MESSAGE_CHARS_SWIFT = Int(chatMaxMessageChars())

/// Swift-side attachment failures, in the same log as Rust's
/// (`forge device logs`, the live stream).
let attachmentLog = ForgeLog("Attachments")
private let draftLog = ForgeLog("Drafts")
private let chatLog = ForgeLog("Chat")

/// The state of a room's live connection, as the chat screen shows it.
public enum ConnectionState: Equatable, Sendable {
    case closed
    case connecting
    case connected
    /// The connection dropped (or the app was in the background); Rust is
    /// reconnecting.
    case reconnecting(reason: String)
}

/// The app's presentation state. It holds no chat rules: the account, the
/// store, sync cursors, reconnects, retries, unread counts and who wrote
/// what are all decided in Rust (`rust/src/lib.rs`). This model mirrors what
/// Rust reports, through command results and one event stream.
@Observable
@MainActor
public final class ChatModel {
    /// How far opening the Rust core has got.
    public enum Phase: Equatable {
        case loading
        /// No account on this device yet, and no Relay devices to talk to:
        /// show sign-up.
        case signedOut
        case ready
        case failed(String)
    }

    public private(set) var phase: Phase = .loading
    public private(set) var account: ChatAccount?
    /// Conversations in the server's order.
    public private(set) var conversations: [ChatConversation] = []
    /// Messages per room, oldest first, for rooms that have been opened.
    public private(set) var messages: [String: [ChatMessage]] = [:]
    public private(set) var connection: [String: ConnectionState] = [:]
    public private(set) var isRefreshing = false
    /// Whether the server has answered a listing since this account was
    /// shown, so an empty list means "no chats" rather than "still asking".
    public private(set) var hasListed = false
    /// Why the last refresh failed (stored conversations stay on screen).
    public private(set) var listError: String?
    /// Why the last send or retry failed, per room.
    public private(set) var sendError: [String: String] = [:]
    /// Why opening a room (going live or catching up) failed, per room. Kept
    /// apart from `sendError`: nothing the person wrote failed.
    public private(set) var roomError: [String: String] = [:]
    /// Set when the server stopped accepting this device's account.
    public private(set) var accountProblem: String?
    /// A failed action, for an alert (`forgeAlert(failure:)`). The view
    /// clears it when dismissed.
    public var actionError: ForgeFailure?
    /// Increases after each message this device sends; a haptic trigger.
    public private(set) var sentCount = 0
    /// Haptics (attached once, at the app's root): failure when one of this
    /// device's messages fails to send (its bubble says so), and a light tap
    /// for someone else's message in a chat that isn't open.
    public private(set) var feedback = ForgeFeedback()
    /// Our messages waiting in Rust's outbox (written offline, or the
    /// server could not be reached). Rust sends them by itself.
    public private(set) var waitingCount = 0
    /// Conversation ids of the groups this device has left or was removed
    /// from: read-only, and they can be deleted.
    public private(set) var leftGroups: Set<String> = []

    /// Opens the core, reports the lifecycle and shuts the core down. The
    /// App (or Device Lab) attaches it with `ForgeLifecycle.attach`.
    public let host: ForgeHost<ChatCore>
    public var core: ChatCore? { host.core }
    /// The on-device assistant, once the core is open. It needs no account.
    public private(set) var assistant: AssistantModel?
    @ObservationIgnored private let assistantEngine: AiModel?
    @ObservationIgnored private let assistantEngines: [AssistantEngineChoice]
    /// The companion (Assistant > Companion), once the core is open.
    public private(set) var companion: CompanionModel?
    @ObservationIgnored private let companionVoice: (@MainActor () -> CompanionVoice)?
    @ObservationIgnored private var eventTask: Task<Void, Never>?
    @ObservationIgnored private var events: ChatEvents?

    /// - Parameters:
    ///   - host: the process's host (`makeChatHost()`).
    ///   - assistantEngine: a single on-device model (tests pass a fake).
    ///   - assistantEngines: the engines to choose from (the app passes
    ///     Apple's model; Device Lab adds Bonsai).
    ///   - companionVoice: the microphone and voice for the companion
    ///     (Device Lab passes the iPhone's); without one it takes typed
    ///     lines.
    public init(
        host: ForgeHost<ChatCore>, assistantEngine: AiModel? = nil,
        assistantEngines: [AssistantEngineChoice] = [],
        companionVoice: (@MainActor () -> CompanionVoice)? = nil
    ) {
        self.host = host
        self.assistantEngine = assistantEngine
        self.assistantEngines = assistantEngines
        self.companionVoice = companionVoice
        // Back from the background: Rust has reopened the connections and
        // this model refreshes the list (`PhaseChanged`); Apple
        // Intelligence may have been turned on meanwhile.
        host.onResume(self) { [weak self] _ in
            self?.assistant?.setInBackground(false)
            self?.becameActive()
        }
        // Off screen, an engine on the GPU stands down (iOS revokes Metal
        // there): Rust stops its answer and hands over to the laptop, or
        // says why the companion is paused.
        host.onBackground(self) { [weak self] in
            self?.assistant?.setInBackground(true)
        }
    }

    /// A model with a host of its own.
    ///   - storageDirectory: where Rust keeps each account's chats; defaults
    ///     to Application Support. Tests pass a temporary folder.
    ///   - useKeychain: keep the account in the Keychain (the default when
    ///     `ForgeServices.install()` has run) or only in memory (tests).
    public convenience init(
        storageDirectory: String? = nil, useKeychain: Bool? = nil,
        assistantEngine: AiModel? = nil,
        assistantEngines: [AssistantEngineChoice] = [],
        companionVoice: (@MainActor () -> CompanionVoice)? = nil
    ) {
        self.init(
            host: makeChatHost(storageDirectory: storageDirectory, useKeychain: useKeychain),
            assistantEngine: assistantEngine, assistantEngines: assistantEngines,
            companionVoice: companionVoice)
    }

    // MARK: Opening and the account

    /// Opens the Rust core and starts listening. Call from `.task`; does
    /// nothing when already open.
    public func open() async {
        guard core == nil else { return }
        phase = .loading
        await host.start()
        guard let core else {
            if case .failed(let message) = host.status { phase = .failed(message) }
            return
        }
        do {
            // Subscribe before reading, so nothing is missed in between.
            let events = try core.chatEvents()
            self.events = events
            assistant = AssistantModel(
                core: core.assistant(), engine: assistantEngine, engines: assistantEngines)
            companion = CompanionModel(core: core.companion(), voice: companionVoice?())
            listen(to: events)
            // Before the tabs appear, so a locked app never shows them.
            appLock = core.appLock()
            showAccount(core.account())
            attachRelay()
        } catch {
            phase = .failed(Self.describe(error))
        }
    }

    /// Relay's core, whose trusted devices are conversations too.
    private var relay: RelayCore?

    /// Lists a conversation with each device Relay trusts, with or without
    /// a chat server account. Call once Relay's core is open; does nothing
    /// the second time.
    public func useRelay(_ relay: RelayCore) {
        guard self.relay !== relay else { return }
        self.relay = relay
        attachRelay()
    }

    private func attachRelay() {
        guard let core, let relay else { return }
        core.useRelay(relay: relay)
        if phase == .signedOut { phase = .ready }
        if phase == .ready { Task { await refresh() } }
    }

    /// Whether Relay's devices are conversations here.
    public var hasDevices: Bool { relay != nil }

    /// Creates an account on the server and signs this device in with it.
    /// Throws so the sign-up form can stay open with the input intact.
    public func signUp(serverURL: String, displayName: String) async throws {
        guard let core else { throw ChatError.ShutDown }
        let account = try await core.signUp(serverUrl: serverURL, displayName: displayName)
        showAccount(account)
    }

    /// Joins a room host's rooms with a word code (N4): the account is
    /// this device's key there, over Relay. `host` is the host's server
    /// address or key; empty uses the current account's server.
    public func joinRoom(host: String, code: String, displayName: String) async throws {
        guard let core else { throw ChatError.ShutDown }
        let account = try await core.joinRoom(host: host, code: code, displayName: displayName)
        showAccount(account)
    }

    /// Forgets the account and its chats on this device.
    public func signOut() {
        guard let core else { return }
        do {
            try core.signOut()
            showAccount(nil)
        } catch {
            actionError = Self.failure(error)
        }
    }

    /// Ends the event stream and shuts Rust down. Sent messages are on disk.
    public func close() {
        events?.cancel()
        eventTask?.cancel()
        host.close()
        events = nil
    }

    /// Reports a lifecycle phase through the host (ForgeLifecycle does this
    /// in the app; tests call it). Rust closes every connection in the
    /// background and reconnects on the way back, then this model refreshes
    /// the list.
    public func setPhase(_ phase: AppPhase) {
        if phase == .terminated {
            close()
            return
        }
        host.report(phase)
    }

    /// The app is on screen again: Apple Intelligence may have been turned
    /// on meanwhile.
    public func becameActive() {
        assistant?.refresh()
    }

    /// Shows `message` in the alert (Swift-side failures: attachments,
    /// voice messages).
    public func showError(_ message: String) {
        actionError = ForgeFailure(title: "Something Went Wrong", message: message)
    }

    // MARK: Group chats (N7, docs/relay-groups.md)

    /// Why a group change was refused, in words.
    public struct GroupRefusal: Error, Equatable {
        public let message: String
        public init(_ message: String) { self.message = message }
    }

    /// What every group chat's conversation id starts with (Rust's
    /// `group_conversation`).
    nonisolated public static let groupConversationPrefix =
        String(groupConversationId(groupId: "x").dropLast())

    /// Whether `conversationId` is a group chat.
    nonisolated public static func isGroup(_ conversationId: String) -> Bool {
        conversationId.hasPrefix(groupConversationPrefix)
    }

    /// The group a conversation id names.
    nonisolated public static func groupId(_ conversationId: String) -> String? {
        isGroup(conversationId) ? String(conversationId.dropFirst(groupConversationPrefix.count)) : nil
    }

    /// Whether group chats can be made here: Relay is open.
    public var hasGroups: Bool { relay != nil }

    /// The trusted devices a group can include, by name.
    public func groupCandidates() -> [Device] {
        (relay?.devices() ?? []).filter(\.trusted).sorted { $0.name < $1.name }
    }

    /// Makes a group of this device and `members` (endpoint ids) and
    /// returns its conversation id, ready to open. Throws so the sheet can
    /// stay open with what was typed.
    public func createGroup(name: String, members: [String]) async throws -> String {
        guard let relay else { throw ChatError.ShutDown }
        let group = try await relay.createGroup(name: name, members: members)
        await refresh()
        return group.conversationId
    }

    /// The group behind `conversationId`, as this device has it now.
    public func group(_ conversationId: String) async -> RelayGroup? {
        guard let relay, let id = Self.groupId(conversationId) else { return nil }
        return try? await relay.group(id: id)
    }

    /// Adds trusted devices to a group (its admin only).
    public func addGroupMembers(_ group: RelayGroup, _ members: [String]) async -> RelayGroup? {
        guard let relay else { return nil }
        do {
            return try await relay.addGroupMembers(id: group.id, members: members)
        } catch {
            actionError = Self.failure(error)
            return nil
        }
    }

    /// Removes a member from a group (its admin only).
    public func removeGroupMember(_ group: RelayGroup, _ member: String) async -> RelayGroup? {
        guard let relay else { return nil }
        do {
            return try await relay.removeGroupMember(id: group.id, member: member)
        } catch {
            actionError = Self.failure(error)
            return nil
        }
    }

    /// Renames a group (its admin only): the group, or why not in words
    /// for the rename sheet to show under its field.
    public func renameGroup(_ group: RelayGroup, _ name: String) async -> Result<RelayGroup, GroupRefusal> {
        guard let relay else { return .failure(GroupRefusal("Relay isn't open.")) }
        do {
            let renamed = try await relay.renameGroup(id: group.id, name: name)
            await refresh()
            return .success(renamed)
        } catch {
            return .failure(GroupRefusal(Self.failure(error).message))
        }
    }

    /// Leaves a group: the conversation stays, read-only.
    public func leaveGroup(_ group: RelayGroup) async {
        guard let relay else { return }
        do {
            try await relay.leaveGroup(id: group.id)
            leftGroups.insert(group.conversationId)
        } catch {
            actionError = Self.failure(error)
        }
    }

    /// Deletes a group conversation this device has left: the group, its
    /// messages and files only it used. Rust refuses a group still in
    /// ("Leave the group first"). True once deleted.
    @discardableResult
    public func deleteGroup(_ conversationId: String) async -> Bool {
        guard let relay, let id = Self.groupId(conversationId) else { return false }
        do {
            try await relay.deleteGroup(id: id)
        } catch {
            actionError = Self.failure(error)
            return false
        }
        conversations.removeAll { $0.id == conversationId }
        messages[conversationId] = nil
        leftGroups.remove(conversationId)
        await refresh()
        return true
    }

    /// "Delivered to 2 of 3" for one of our messages in a group, or nil.
    public func groupDelivery(_ message: ChatMessage) -> String? {
        guard message.isMine, let relay, let id = Self.groupId(message.conversationId),
            let d = try? relay.groupDelivery(id: id, messageId: message.id), d.of > 1
        else { return nil }
        return "Delivered to \(d.delivered) of \(d.of)"
    }

    // MARK: Conversation list

    /// Re-lists rooms from the server (pull to refresh, and on resume).
    public func refresh() async {
        // Relay alone (no server account) still lists its device and
        // group conversations.
        guard let core, account != nil || relay != nil else { return }
        isRefreshing = true
        defer { isRefreshing = false }
        do {
            conversations = try await core.listConversations()
            listError = nil
        } catch {
            listError = Self.describe(error)
            // What Rust kept, which includes devices and groups listed
            // just now even when the server couldn't be reached.
            conversations = core.cachedConversations()
        }
        if let groups = try? await relay?.groups() {
            leftGroups = Set(groups.filter(\.left).map(\.conversationId))
        }
        hasListed = true
    }

    public func title(of conversationId: String) -> String {
        conversation(conversationId)?.title ?? conversationId
    }

    public func conversation(_ id: String) -> ChatConversation? {
        conversations.first { $0.id == id }
    }

    /// The list as the Chats tab shows it: most recent activity first.
    /// Rooms without messages keep the server's order, after the rest.
    public var sortedConversations: [ChatConversation] {
        conversations.enumerated()
            .sorted { a, b in
                let (left, right) = (activity(a.element), activity(b.element))
                return left != right ? left > right : a.offset < b.offset
            }
            .map(\.element)
    }

    /// Rooms with the unread dot, for the tab's badge.
    public var unreadConversationCount: Int {
        conversations.filter(\.showsUnread).count
    }

    private func activity(_ conversation: ChatConversation) -> Int64 {
        max(conversation.lastMessage?.sentAt ?? .min, conversation.lastMessageAt ?? .min)
    }

    /// Creates a conversation and returns its id, ready to open. Throws so
    /// the sheet can stay open with the title intact.
    public func createConversation(title: String) async throws -> String {
        guard let core else { throw ChatError.ShutDown }
        let conversation = try await core.createConversation(title: title)
        if self.conversation(conversation.id) == nil {
            conversations.append(conversation)
        }
        return conversation.id
    }

    /// Marks the room read here and on the server (a swipe).
    public func markRead(_ conversationId: String) async {
        guard let core else { return }
        do {
            try await core.markRead(conversationId: conversationId)
        } catch {
            actionError = Self.failure(error)
        }
    }

    /// Mark as Read from a swipe or menu, which closes at once: the unread
    /// dot goes when Rust has marked it here and on the server.
    public func startMarkingRead(_ conversationId: String) {
        Task { await markRead(conversationId) }
    }

    /// Shows the room as unread until it is opened (a swipe).
    public func markUnread(_ conversationId: String) {
        perform { try $0.setMarkedUnread(conversationId: conversationId, marked: true) }
    }

    /// Mutes or unmutes the room's notifications on this iPhone.
    public func setMuted(_ conversationId: String, _ muted: Bool) {
        perform { try $0.setMuted(conversationId: conversationId, muted: muted) }
    }

    /// The app lock setting (Rust keeps it); `appLockMethod` says how it
    /// would unlock here, nil when this iPhone can't lock at all.
    public private(set) var appLock = false
    public var appLockMethod: String? { RelayFFI.appLockMethod() }

    public func setAppLock(_ enabled: Bool) {
        perform { try $0.setAppLock(enabled: enabled) }
        appLock = core?.appLock() ?? false
    }

    private func perform(_ action: (ChatCore) throws -> Void) {
        guard let core else { return }
        do {
            try action(core)
        } catch {
            actionError = Self.failure(error)
        }
    }

    // MARK: A conversation

    public func messages(in conversationId: String) -> [ChatMessage] {
        messages[conversationId] ?? []
    }

    /// Where one of our messages is: sending, sent, read or failed. Rust
    /// decides "read" from the other accounts' read cursors.
    public func delivery(of message: ChatMessage) -> ChatDelivery {
        chatDelivery(message: message, conversation: conversation(message.conversationId))
    }

    /// Opens a room: shows stored messages, goes live, then catches up.
    public func enter(_ conversationId: String) async {
        guard let core else { return }
        messages[conversationId] = core.cachedMessages(conversationId: conversationId)
        switch connection[conversationId] {
        case .connected, .reconnecting: break
        case .closed, .connecting, nil: connection[conversationId] = .connecting
        }
        roomError[conversationId] = nil
        do {
            try core.subscribe(conversationId: conversationId)
        } catch {
            // No stream started, so no event will ever move the room on from
            // "Connecting…": say it isn't connected, and why.
            connection[conversationId] = .closed
            roomError[conversationId] = Self.describe(error)
            return
        }
        do {
            messages[conversationId] = try await core.syncMessages(conversationId: conversationId)
        } catch {
            // Live, but the catch-up failed: stored messages stay on screen.
            roomError[conversationId] = Self.describe(error)
        }
    }

    /// Leaves a room. Messages still being sent finish anyway.
    public func leave(_ conversationId: String) {
        try? core?.unsubscribe(conversationId: conversationId)
    }

    /// Sends `text`, as an answer to `replyTo` if given. The bubble
    /// appears through `.messageReceived`. Offline, it waits in Rust's
    /// outbox (still "Sending…") and goes out when the server is back, even
    /// after a relaunch. Sending clears the room's draft. False when Rust
    /// refused it before keeping it (too long, say): no bubble holds the
    /// words, so the screen gives the text back.
    @discardableResult
    public func send(_ text: String, to conversationId: String, replyTo: String? = nil) async -> Bool {
        guard let core else { return false }
        let body = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return false }
        sendError[conversationId] = nil
        defer { updateWaitingCount() }
        do {
            _ = try await core.sendReply(
                conversationId: conversationId, body: body, replyTo: replyTo)
            sentCount += 1
            return true
        } catch {
            sendError[conversationId] = Self.describe(error)
            return !Self.refusedBeforeKeeping(error)
        }
    }

    /// Sends a failed (or still waiting) message again now.
    public func retry(_ message: ChatMessage) async {
        guard let core, message.status != .sent else { return }
        sendError[message.conversationId] = nil
        do {
            _ = try await core.retryMessage(messageId: message.id)
        } catch {
            sendError[message.conversationId] = Self.describe(error)
        }
        updateWaitingCount()
    }

    /// Sends photos and documents (copied into Rust's attachment store at
    /// once), with `text` as an optional caption. Like `send`, they wait in
    /// the outbox while the server cannot be reached. False when Rust
    /// refused them before keeping them, so the screen gives the files and
    /// caption back.
    @discardableResult
    public func send(
        files: [ChatOutgoingFile], text: String, to conversationId: String, replyTo: String? = nil
    ) async -> Bool {
        guard let core, !files.isEmpty else { return false }
        sendError[conversationId] = nil
        defer { updateWaitingCount() }
        do {
            _ = try await core.sendFiles(
                conversationId: conversationId,
                body: text.trimmingCharacters(in: .whitespacesAndNewlines),
                replyTo: replyTo, files: files)
            sentCount += 1
            return true
        } catch {
            sendError[conversationId] = Self.describe(error)
            return !Self.refusedBeforeKeeping(error)
        }
    }

    /// The attachment's file on this iPhone, fetching it from the server
    /// the first time (Rust checks it against its id). Nil if that fails.
    public func localFile(for attachment: ChatAttachment) async -> URL? {
        guard let core else { return nil }
        if let path = core.attachmentFile(attachmentId: attachment.id) {
            return URL(fileURLWithPath: path)
        }
        do {
            let path = try await core.fetchAttachment(attachmentId: attachment.id)
            return URL(fileURLWithPath: path)
        } catch {
            attachmentLog.warn("fetch of \(attachment.id) failed: \(error)")
            return nil
        }
    }

    /// Replaces the text of one of our sent messages, for everyone. False
    /// when it failed (the alert says why), so the screen keeps the edit.
    @discardableResult
    public func edit(_ message: ChatMessage, to text: String) async -> Bool {
        guard let core else { return false }
        let body = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty, body != message.body else { return true }
        do {
            upsert(try await core.editMessage(messageId: message.id, body: body))
            return true
        } catch {
            actionError = Self.failure(error)
            return false
        }
    }

    /// Deletes one of our messages for everyone (a "deleted" placeholder
    /// stays). One that was never sent is simply removed.
    /// Messages being deleted right now: the confirmation dialog that asked
    /// has closed, so the bubble shows "Deleting…" until Rust answers.
    public private(set) var deleting: Set<String> = []

    /// Delete from the confirmation dialog, which closes at once.
    public func startDeleting(_ message: ChatMessage) {
        deleting.insert(message.id)
        Task {
            await delete(message)
            deleting.remove(message.id)
        }
    }

    public func delete(_ message: ChatMessage) async {
        guard let core else { return }
        do {
            if let tombstone = try await core.deleteMessage(messageId: message.id) {
                upsert(tombstone)
            } else {
                remove(message.id, from: message.conversationId)
            }
        } catch {
            actionError = Self.failure(error)
        }
        updateWaitingCount()
    }

    /// Adds our `emoji` to a message, or takes it away if it is already ours.
    public func toggleReaction(_ emoji: String, on message: ChatMessage) async {
        guard let core else { return }
        let mine = message.reactions.contains { $0.emoji == emoji && $0.mine }
        do {
            upsert(try await core.setReaction(messageId: message.id, emoji: emoji, on: !mine))
        } catch {
            actionError = Self.failure(error)
        }
    }

    /// The room's unsent composer text, kept by Rust across launches.
    public func draft(for conversationId: String) -> String {
        core?.draft(conversationId: conversationId) ?? ""
    }

    /// Saves the composer's text (empty clears the draft).
    public func saveDraft(_ text: String, for conversationId: String) {
        // Saved on every edit, so no alert per keystroke: a failure is
        // logged, and the text stays in the composer.
        do {
            try core?.setDraft(conversationId: conversationId, text: text)
        } catch {
            draftLog.warn("Couldn't save a draft: \(Self.describe(error))")
        }
    }

    /// Messages on this iPhone containing every word of `query` (as word
    /// starts, ignoring case and accents), newest first: in one room, or in
    /// all with nil. Rust searches its SQLite full-text index.
    public func search(_ query: String, in conversationId: String? = nil) async -> [ChatMessage] {
        guard let core, !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return []
        }
        do {
            return try await core.search(query: query, conversationId: conversationId)
        } catch {
            return []
        }
    }

    /// A loaded message of a room, for quoting the message a reply answers.
    public func message(_ id: String, in conversationId: String) -> ChatMessage? {
        messages[conversationId]?.first { $0.id == id }
    }

    private func updateWaitingCount() {
        waitingCount = Int(core?.outboxCount() ?? 0)
    }

    // MARK: Events

    private func listen(to events: ChatEvents) {
        eventTask = Task { [weak self] in
            while let event = await events.next() {
                guard let self else { return }
                self.apply(event)
            }
        }
    }

    /// Applies one Rust event. Internal so tests can drive it directly.
    func apply(_ event: ChatEvent) {
        switch event {
        case .accountChanged(let account):
            showAccount(account)
        case .accountRejected(let reason):
            accountProblem = reason
        case .conversationUpdated(let conversation):
            if let index = conversations.firstIndex(where: { $0.id == conversation.id }) {
                conversations[index] = conversation
            } else {
                conversations.append(conversation)
            }
        case .notify:
            // Someone else's new message in a room that isn't open (and isn't
            // muted). Rust posts the notification itself (rust/src/alerts.rs)
            // and keeps every room live for it; in the app, a light tap.
            feedback.play(.refresh)
        case .messageReceived(let message):
            upsert(message)
            if message.isMine { updateWaitingCount() }
        case .messageUpdated(let message):
            // Edits, deletions and reactions, by anyone. Only rooms already
            // on screen keep a list; the rest read the store when opened.
            if messages[message.conversationId]?.contains(where: { $0.id == message.id }) == true {
                upsert(message)
            }
        case .messageRemoved(let room, let id):
            remove(id, from: room)
            updateWaitingCount()
        case .messageStatusChanged(let room, let id, let status):
            updateWaitingCount()
            guard var list = messages[room], let index = list.firstIndex(where: { $0.id == id })
            else { break }
            // A `.sent` message also carries the server's time and may move:
            // re-read the store.
            if status == .failed && list[index].isMine { feedback.play(.failure) }
            let stored = core?.cachedMessages(conversationId: room) ?? []
            if stored.contains(where: { $0.id == id }) {
                messages[room] = stored
            } else {
                list[index].status = status
                messages[room] = list
            }
        case .streamConnected(let conversationId):
            connection[conversationId] = .connected
        case .streamDisconnected(let conversationId, let reason, let willRetry):
            connection[conversationId] = willRetry ? .reconnecting(reason: reason) : .closed
        case .phaseChanged(_, let resumed):
            // Back from the background: Rust has reconnected the rooms; fetch
            // what changed meanwhile.
            if resumed { Task { await refresh() } }
        case .eventsDropped:
            // Fell behind: the store is the truth.
            reloadFromStore()
        }
    }

    private func upsert(_ message: ChatMessage) {
        var list = messages[message.conversationId] ?? []
        if let index = list.firstIndex(where: { $0.id == message.id }) {
            list[index] = message
        } else {
            list.append(message)
        }
        list.sort { ($0.sentAt, $0.id) < ($1.sentAt, $1.id) }
        messages[message.conversationId] = list
    }

    private func remove(_ id: String, from conversationId: String) {
        messages[conversationId]?.removeAll { $0.id == id }
    }

    private func reloadFromStore() {
        guard let core else { return }
        conversations = core.cachedConversations()
        for room in messages.keys {
            messages[room] = core.cachedMessages(conversationId: room)
        }
    }

    /// Switches the screens to `account` (nil: sign-up), starting fresh.
    private func showAccount(_ newAccount: ChatAccount?) {
        let changed = newAccount != account || phase == .loading
        account = newAccount
        guard changed else { return }
        accountProblem = nil
        messages = [:]
        connection = [:]
        sendError = [:]
        listError = nil
        hasListed = false
        conversations = core?.cachedConversations() ?? []
        updateWaitingCount()
        phase = newAccount == nil && relay == nil ? .signedOut : .ready
        if phase == .ready {
            Task { await refresh() }
        }
    }

    // MARK: Helpers

    /// Whether Rust refused a message before keeping it: by its rules (too
    /// long, too many files, a reply to a message that is gone), because
    /// there is no account or the app is closing, or because a picked file
    /// couldn't be copied in (`Storage`, before any file went). Rust
    /// promises that every other failure leaves a bubble that says
    /// "Not Sent" and can be retried (a file that went missing after the
    /// message was kept is `NotSent`, not `InvalidInput`).
    nonisolated static func refusedBeforeKeeping(_ error: Error) -> Bool {
        switch error as? ChatError {
        case .InvalidInput?, .NotSignedIn?, .Storage?, .ShutDown?: return true
        default: return false
        }
    }

    /// Whether this launch uses throwaway test data (`-ForgeUITestData`, or
    /// ForgeKit's `-ForgeTemporaryData`, so one argument works for every app
    /// in Device Lab).
    nonisolated static let usesTestData =
        ProcessInfo.processInfo.arguments.contains("-ForgeUITestData")
            || ProcessInfo.processInfo.arguments.contains("-ForgeTemporaryData")
        || ProcessInfo.processInfo.arguments.contains("-ForgeTemporaryData")

    /// A fresh folder for one test-data launch.
    nonisolated static func temporaryDirectory() throws -> String {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("ChatUITest-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url.path
    }

    /// `error` for the alert, titled `title`, in Chat's words.
    nonisolated public static func failure(_ error: Error, title: String = "Something Went Wrong") -> ForgeFailure {
        ForgeFailure(title: title, message: describe(error))
    }

    /// Text for the screen. Most `reason` fields are diagnostics from Rust:
    /// they go to the device log (`forge device logs`), and the screen gets
    /// words instead. `InvalidInput`'s reason is written for people (an
    /// empty or too long name, say).
    nonisolated public static func describe(_ error: Error) -> String {
        guard let error = error as? ChatError else { return error.localizedDescription }
        chatLog.warn("\(error)")
        switch error {
        case .Network:
            return "Can't reach the chat server. Check your connection and try again."
        case .Certificate: return "The chat server's identity couldn't be checked, so Chat didn't connect."
        case .Http(let status, _): return "The chat server had a problem (error \(status)). Try again later."
        case .BadResponse: return "The chat server sent something Chat doesn't understand. Try again later."
        case .Cancelled: return "Cancelled."
        case .NotFound: return "That conversation no longer exists."
        case .UnsupportedOnHost: return "This isn't available on this iPhone."
        case .InvalidInput(let reason): return "Check your input: \(reason)"
        case .NotSent(let reason): return "It wasn't sent: \(reason). It's kept here as not sent."
        case .NotSignedIn: return "Sign up first."
        case .Unauthorized:
            return "The server no longer knows this account. Sign out and sign up again."
        case .Storage: return "Your chats couldn't be read or saved on this iPhone."
        case .InUse: return "Chat's data is open somewhere else in this app. Close it there and try again."
        case .ShutDown: return "The app is closing."
        case .Internal: return "Something went wrong in Chat. Try again."
        }
    }

    nonisolated static func applicationSupportDirectory() throws -> String {
        let base = try FileManager.default
            .url(
                for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil,
                create: true
            )
            .appendingPathComponent("Chat", isDirectory: true)
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        return base.path
    }
}
