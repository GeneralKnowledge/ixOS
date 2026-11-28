@preconcurrency import RelayFFI
import PhotosUI
import QuickLook
import ForgeUI
import SwiftUI
import UniformTypeIdentifiers

#if canImport(UIKit)
    import UIKit
#elseif canImport(AppKit)
    import AppKit
#endif

/// One conversation. Goes live on appear (which also marks it read, here
/// and on the server), leaves on disappear, and sends from the composer
/// pinned above the keyboard. Touch and hold a bubble to react, reply,
/// copy, edit or delete. The composer's text is kept as a draft. Failed
/// messages are red: tap one to retry.
struct ChatView: View {
    let model: ChatModel
    let conversationId: String
    /// A message to scroll to and highlight once the room is shown (from a
    /// search result).
    var focusMessage: String? = nil

    @State private var draft = ""
    @Environment(\.forgeTheme) private var theme
    @State private var draftLoaded = false
    @State private var replyingTo: ChatMessage?
    @State private var editing: ChatMessage?
    /// The draft put aside while editing, restored afterwards.
    @State private var stashedDraft = ""
    @State private var deleting: ChatMessage?
    @State private var searching = false
    @State private var showingGroup = false
    /// The group was deleted from Group Info: the conversation closes
    /// once the sheet has.
    @State private var groupDeleted = false
    @Environment(\.dismiss) private var dismissConversation
    @State private var jumpTarget: String?
    @State private var highlighted: String?
    /// Whether the end of the transcript is on screen. A new message
    /// scrolls into view only then (or when it is your own), so reading
    /// back through the conversation isn't interrupted.
    @State private var atBottom = true
    /// A message came in while you were reading further up.
    @State private var newBelow = false
    /// The first message that came in while you were reading further up:
    /// an "X new messages" divider sits above it until you leave the chat.
    @State private var firstUnread: String?
    /// Photos and documents picked for the next message.
    @State private var staged: [StagedFile] = []
    @State private var pickingPhotos = false
    @State private var photoItems: [PhotosPickerItem] = []
    @State private var pickingFiles = false
    /// The attachment open in Quick Look.
    @State private var previewURL: URL?
    @Environment(\.openURL) private var openURL
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Records voice messages (Forge's audio module).
    @State private var recorder = ForgeAudioRecorder(maxDuration: 300)
    @State private var microphoneDenied = false
    @FocusState private var composing: Bool

    private var messages: [ChatMessage] { model.messages(in: conversationId) }
    private var muted: Bool { model.conversation(conversationId)?.muted ?? false }

    // `body` is split into small pieces: as one expression it was too big
    // for the Swift type checker to finish in reasonable time.
    var body: some View {
        let content = transcript
            .safeAreaInset(edge: .top, spacing: 0) {
                ConnectionBanner(
                    state: model.connection[conversationId] ?? .connecting,
                    problem: model.roomError[conversationId],
                    reconnect: { Task { await model.enter(conversationId) } }
                )
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { composer }
        return lifecycle(attachmentPickers(navigation(content)))
    }

    private var transcript: some View {
        ScrollViewReader { proxy in
            scrolling(transcriptList, proxy: proxy)
                .overlay(alignment: .bottom) {
                    if newBelow {
                        Button(newMessagesLabel, systemImage: "arrow.down") {
                            withForgeAnimation(.standard, reduceMotion: reduceMotion) { proxy.scrollTo(Self.bottom, anchor: .bottom) }
                        }
                        .relayProminentButton()
                        .buttonBorderShape(.capsule)
                        .controlSize(.small)
                        .padding(.bottom, 8)
                        .transition(.opacity)
                        .accessibilityIdentifier("chat.newMessages")
                    }
                }
        }
    }

    private var transcriptList: some View {
        ScrollView {
            LazyVStack(spacing: 2) {
                ForEach(Transcript.rows(messages, unreadFrom: firstUnread)) { row in
                    transcriptRow(row)
                }
                Color.clear.frame(height: 1).id(Self.bottom)
                    .onAppear { if !Self.measuresScroll { reachedBottom(true) } }
                    .onDisappear { if !Self.measuresScroll { reachedBottom(false) } }
            }
            .padding(.horizontal)
            .padding(.vertical, 8)
        }
        .modifier(BottomTracking(reached: reachedBottom))
    }

    /// iOS 18 measures how far the end is (`BottomTracking`); iOS 17 relies
    /// on the end marker appearing, which a lazy stack may keep "on screen"
    /// a little after you scroll up.
    private static var measuresScroll: Bool {
        if #available(iOS 18, macOS 15, *) { return true }
        return false
    }

    private func reachedBottom(_ reached: Bool) {
        atBottom = reached
        if reached { withForgeAnimation(.standard, reduceMotion: reduceMotion) { newBelow = false } }
    }

    private var newMessagesLabel: String {
        let count = Transcript.unreadCount(messages, from: firstUnread)
        return count == 1 ? "1 New Message" : "\(count) New Messages"
    }

    @ViewBuilder
    private func transcriptRow(_ row: Transcript.Row) -> some View {
        switch row.kind {
        case .unread(let count):
            HStack(spacing: 8) {
                VStack { Divider() }
                Text(count == 1 ? "1 new message" : "\(count) new messages")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.colors.accent.text)
                VStack { Divider() }
            }
            .padding(.vertical, 8)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("chat.unreadDivider")
        case .separator(let date):
            Text(date.transcriptLabel)
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.top, 12)
                .padding(.bottom, 4)
        case .event(let message):
            // What changed in a group ("Create added Tablet"): a centred
            // caption, as Messages shows it, not a bubble.
            Text(message.body)
                .font(.caption)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
                .accessibilityIdentifier("chat.event")
        case .message(let message, let place):
            MessageBubble(
                model: model,
                message: message,
                place: place,
                delivery: place.showsDelivery ? model.delivery(of: message) : nil,
                quoted: quote(for: message),
                highlighted: highlighted == message.id,
                actions: actions(for: message)
            )
        }
    }

    private func scrolling(_ content: some View, proxy: ScrollViewProxy) -> some View {
        content
            .modifier(OpensAtBottom())
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: messages.last?.id) { _, _ in
                guard jumpTarget == nil, highlighted == nil else { return }
                // A group's change line isn't news to scroll to or count.
                if !atBottom, messages.last?.isEvent == true { return }
                guard atBottom || messages.last?.isMine == true else {
                    // Stay where you are reading; the pill counts what came
                    // in, and the divider marks where it starts.
                    if !newBelow { firstUnread = messages.last?.id }
                    withForgeAnimation(.standard, reduceMotion: reduceMotion) { newBelow = true }
                    return
                }
                withForgeAnimation(.standard, reduceMotion: reduceMotion) { proxy.scrollTo(Self.bottom, anchor: .bottom) }
            }
            .onChange(of: composing) { _, focused in
                // The keyboard is coming up: keep the newest message in view.
                if focused && editing == nil {
                    withForgeAnimation(.standard, reduceMotion: reduceMotion) { proxy.scrollTo(Self.bottom, anchor: .bottom) }
                }
            }
            .onChange(of: jumpTarget) { _, target in
                guard let target else { return }
                jump(to: target, proxy: proxy)
            }
    }

    private func jump(to target: String, proxy: ScrollViewProxy) {
        withForgeAnimation(.standard, reduceMotion: reduceMotion) { proxy.scrollTo(target, anchor: .center) }
        highlighted = target
        jumpTarget = nil
        Task {
            try? await Task.sleep(for: .seconds(1.5))
            withForgeAnimation(.standard, reduceMotion: reduceMotion) { if highlighted == target { highlighted = nil } }
        }
    }

    private var composer: Composer {
        Composer(
            draft: $draft,
            focused: $composing,
            context: composerContext,
            problem: model.sendError[conversationId],
            staged: staged,
            recorder: recorder,
            cancel: cancelContext,
            pickPhotos: { pickingPhotos = true },
            pickFiles: { pickingFiles = true },
            unstage: { file in
                file.release()
                staged.removeAll { $0.id == file.id }
            },
            startRecording: startRecording,
            cancelRecording: { recorder.cancel() },
            sendRecording: sendRecording,
            send: send
        )
    }

    private func sendRecording() {
        if let recording = recorder.stop() { sendVoice(recording) }
    }

    private var moreMenu: some View {
        Menu("More", systemImage: "ellipsis.circle") {
            Button("Search in Conversation", systemImage: "magnifyingglass") {
                searching = true
            }
            .accessibilityIdentifier("chat.search")
            if ChatModel.isGroup(conversationId) {
                Button("Group Info", systemImage: "person.3") {
                    showingGroup = true
                }
                .accessibilityIdentifier("chat.groupInfo")
            }
            if muted {
                Button("Unmute", systemImage: "bell") {
                    model.setMuted(conversationId, false)
                }
                .accessibilityIdentifier("chat.unmute")
            } else {
                Button("Mute", systemImage: "bell.slash") {
                    model.setMuted(conversationId, true)
                }
                .accessibilityIdentifier("chat.mute")
            }
        }
        .accessibilityIdentifier("chat.more")
    }

    private var deletingShown: Binding<Bool> {
        Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } })
    }

    private var deleteTitle: LocalizedStringKey {
        deleting?.status == .sent ? "Delete this message for everyone?" : "Delete this unsent message?"
    }

    /// Title, the More menu, search, and the delete confirmation.
    private func navigation(_ content: some View) -> some View {
        content
            .navigationTitle(model.title(of: conversationId))
            #if os(iOS)
                .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .primaryAction) { moreMenu }
            }
            .sheet(
                isPresented: $showingGroup,
                onDismiss: {
                    if groupDeleted {
                        dismissConversation()
                    } else {
                        Task { await model.refresh() }
                    }
                }
            ) {
                GroupInfoView(model: model, conversationId: conversationId) {
                    groupDeleted = true
                }
            }
            .sheet(isPresented: $searching) {
                MessageSearchSheet(model: model, conversationId: conversationId) { found in
                    searching = false
                    jumpTarget = found.id
                }
            }
            .confirmationDialog(
                deleteTitle,
                isPresented: deletingShown,
                titleVisibility: .visible,
                presenting: deleting
            ) { message in
                Button(message.status == .sent ? "Delete for Everyone" : "Delete", role: .destructive) {
                    // The dialog closes at once; the bubble says "Deleting…"
                    // until the server answers.
                    model.startDeleting(message)
                }
            }
    }

    /// The photo and file pickers, Quick Look, and the microphone alert.
    private func attachmentPickers(_ content: some View) -> some View {
        content
            .photosPicker(
                isPresented: $pickingPhotos, selection: $photoItems,
                maxSelectionCount: MAX_ATTACHMENTS_PER_MESSAGE_SWIFT, matching: .images
            )
            .onChange(of: photoItems) { _, items in
                guard !items.isEmpty else { return }
                photoItems = []
                Task { await stagePhotos(items) }
            }
            .fileImporter(
                isPresented: $pickingFiles, allowedContentTypes: [.item],
                allowsMultipleSelection: true
            ) { result in
                Task { await stageDocuments(result) }
            }
            .quickLookPreview($previewURL)
            .alert("Microphone Access Is Off", isPresented: $microphoneDenied) {
                microphoneAlertButtons
            } message: {
                Text("To record voice messages, allow Relay to use the microphone in Settings.")
            }
    }

    @ViewBuilder
    private var microphoneAlertButtons: some View {
        #if os(iOS)
            Button("Open Settings") { ForgePermissions.openSettings() }
        #endif
        Button("OK", role: .cancel) {}
    }

    /// Haptics, entering and leaving the room, and saving the draft.
    private func lifecycle(_ content: some View) -> some View {
        content
            .sensoryFeedback(.impact(weight: .light), trigger: model.sentCount)
            .task { await appear() }
            .task(id: draft) { await autosaveDraft() }
            .onDisappear(perform: disappear)
    }

    private func appear() async {
        if !draftLoaded {
            draft = model.draft(for: conversationId)
            draftLoaded = true
        }
        // A recording that ends by itself (the 5-minute limit, or a
        // phone call) is sent rather than lost.
        recorder.onFinish = { recording in
            if let recording { sendVoice(recording) }
        }
        await model.enter(conversationId)
        if let focusMessage { jumpTarget = focusMessage }
    }

    private func autosaveDraft() async {
        // Saved half a second after the last keystroke (and on leaving).
        guard draftLoaded, editing == nil else { return }
        try? await Task.sleep(for: .milliseconds(500))
        guard !Task.isCancelled else { return }
        model.saveDraft(draft, for: conversationId)
    }

    private func disappear() {
        recorder.cancel()
        ForgeAudioPlayer.shared.stop()
        model.saveDraft(editing == nil ? draft : stashedDraft, for: conversationId)
        model.leave(conversationId)
    }

    private static let bottom = "bottom"

    private var composerContext: Composer.Context? {
        if let editing { return .editing(editing) }
        if let replyingTo { return .replying(replyingTo) }
        return nil
    }

    private func quote(for message: ChatMessage) -> Quote? {
        guard let id = message.replyTo else { return nil }
        return Quote(id: id, original: model.message(id, in: conversationId))
    }

    private func actions(for message: ChatMessage) -> BubbleActions {
        BubbleActions(
            retry: { Task { await model.retry(message) } },
            reply: {
                editing = nil
                replyingTo = message
                composing = true
            },
            edit: {
                if editing == nil { stashedDraft = draft }
                replyingTo = nil
                editing = message
                draft = message.body
                composing = true
            },
            delete: { deleting = message },
            react: { emoji in Task { await model.toggleReaction(emoji, on: message) } },
            jump: { jumpTarget = $0 },
            open: { attachment in
                if attachment.isFolder {
                    if let url = model.folderURL(for: attachment) {
                        openURL(url)
                    } else {
                        model.showError(String(localized: "This folder is no longer on this iPhone."))
                    }
                    return
                }
                Task {
                    if let url = await model.previewFile(for: attachment) { previewURL = url }
                }
            },
            play: { attachment in
                Task {
                    guard let url = await model.localFile(for: attachment) else {
                        model.showError(String(localized: "This voice message could not be downloaded."))
                        return
                    }
                    do {
                        try ForgeAudioPlayer.shared.toggle(url)
                    } catch {
                        model.showError(error.localizedDescription)
                    }
                }
            }
        )
    }

    /// Starts a voice message (asking for the microphone the first time).
    private func startRecording() {
        ForgeAudioPlayer.shared.stop()
        composing = false
        Task {
            do {
                try await recorder.start()
            } catch ForgeAudioError.microphoneDenied {
                microphoneDenied = true
            } catch {
                model.showError(error.localizedDescription)
            }
        }
    }

    /// Sends a recording as a voice message (an `audio/mp4` attachment),
    /// answering the message being replied to, if any.
    private func sendVoice(_ recording: ForgeAudioRecorder.Recording) {
        let file = ChatOutgoingFile(
            path: recording.url.path, name: AttachmentFiles.voiceMessageName, mime: "audio/mp4")
        let replyTo = replyingTo?.id
        replyingTo = nil
        Task {
            await model.send(files: [file], text: "", to: conversationId, replyTo: replyTo)
            // Rust has its own copy now.
            try? FileManager.default.removeItem(at: recording.url)
        }
    }

    /// Shrinks picked photos to JPEG files and adds them to the next message.
    private func stagePhotos(_ items: [PhotosPickerItem]) async {
        for item in items {
            guard staged.count < MAX_ATTACHMENTS_PER_MESSAGE_SWIFT else { break }
            do {
                guard let data = try await item.loadTransferable(type: Data.self) else { continue }
                staged.append(try await AttachmentFiles.preparePhoto(data))
            } catch {
                attachmentLog.warn("photo not added: \(error)")
                model.showError(String(localized: "That photo couldn't be added (\(error.localizedDescription))."))
            }
        }
    }

    /// Copies picked documents (off the main thread) and adds them to the
    /// next message.
    private func stageDocuments(_ result: Result<[URL], Error>) async {
        switch result {
        case .success(let urls):
            for url in urls.prefix(MAX_ATTACHMENTS_PER_MESSAGE_SWIFT - staged.count) {
                do {
                    staged.append(try await AttachmentFiles.prepareDocument(url))
                } catch {
                    attachmentLog.warn("document not added: \(error)")
                    model.showError(String(localized: "\(url.lastPathComponent) couldn't be added (\(error.localizedDescription))."))
                }
            }
        case .failure(let error):
            attachmentLog.warn("document picker failed: \(error)")
            model.showError(error.localizedDescription)
        }
    }

    private func cancelContext() {
        if editing != nil {
            editing = nil
            draft = stashedDraft
        }
        replyingTo = nil
    }

    /// Nothing started since a send cleared the composer: no text, files,
    /// reply or edit. Only then does a refused send come back.
    private var composerIsEmpty: Bool {
        draft.isEmpty && staged.isEmpty && replyingTo == nil && editing == nil
    }

    /// Clears the composer at once, and gives everything back if Rust
    /// refuses it (too long, say), unless something new has been started
    /// meanwhile: a refusal never loses what was written.
    private func send() {
        let text = draft
        let answering = replyingTo
        if editing == nil && !staged.isEmpty {
            let sending = staged
            staged = []
            replyingTo = nil
            draft = ""
            Task {
                let kept = await model.send(
                    files: sending.map(\.outgoing), text: text, to: conversationId, replyTo: answering?.id)
                // Refused: the files and caption come back to the composer.
                if !kept && composerIsEmpty {
                    staged = sending
                    draft = text
                    replyingTo = answering
                    return
                }
                // Rust copied the files into its store during the send, so
                // the private copies can go.
                sending.forEach { $0.release() }
            }
            return
        }
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        if let message = editing {
            editing = nil
            draft = stashedDraft
            // What the composer held besides the edit, for this submission
            // only (a later edit replaces `stashedDraft`); unchanged, the
            // edit comes back (files staged before it stay staged).
            let draftBefore = draft
            let stagedBefore = staged.map(\.id)
            let replyBefore = replyingTo?.id
            Task {
                // Failed (the alert says why): back to editing, with the edit.
                let saved = await model.edit(message, to: text)
                if !saved, editing == nil, draft == draftBefore,
                   staged.map(\.id) == stagedBefore, replyingTo?.id == replyBefore {
                    editing = message
                    draft = text
                }
            }
            return
        }
        replyingTo = nil
        draft = ""
        // Not tied to the view: leaving the room does not cancel the send.
        Task {
            let kept = await model.send(text, to: conversationId, replyTo: answering?.id)
            if !kept && composerIsEmpty {
                draft = text
                replyingTo = answering
            }
        }
    }
}

/// Most files one message may carry, from Rust
/// (`MAX_ATTACHMENTS_PER_MESSAGE`).
let MAX_ATTACHMENTS_PER_MESSAGE_SWIFT = Int(chatMaxAttachmentsPerMessage())

/// The reactions offered at the top of a bubble's menu.
let quickReactions = ["👍", "❤️", "😂", "😮", "😢", "🙏"]

/// What every trusted device's conversation id starts with (Rust's
/// `device_conversation`).
let deviceConversationPrefix = String(deviceConversationId(endpointId: "x").dropLast())

/// What a bubble's menu and taps do.
struct BubbleActions {
    var retry: () -> Void
    var reply: () -> Void
    var edit: () -> Void
    var delete: () -> Void
    var react: (String) -> Void
    /// Scrolls to another message (the one a reply quotes).
    var jump: (String) -> Void
    /// Opens an attachment in Quick Look.
    var open: (ChatAttachment) -> Void
    /// Plays or pauses a voice message.
    var play: (ChatAttachment) -> Void
}

/// The message a reply answers: `original` is nil when it is not loaded.
struct Quote {
    let id: String
    let original: ChatMessage?
}

/// The transcript's rows: messages grouped by author and time, with a time
/// separator at each new day or after an hour's quiet, as Messages does.
enum Transcript {
    /// Messages from the same author closer together than this form a group.
    static let groupGap: Int64 = 5 * 60 * 1000
    /// A pause longer than this gets a time separator.
    static let separatorGap: Int64 = 60 * 60 * 1000

    /// Where a bubble sits in its group.
    struct Place: Equatable {
        var startsGroup: Bool
        var endsGroup: Bool
        /// Show the author's name above it (others' messages only).
        var showsAuthor: Bool
        /// Show sending, delivered, read or failed under it: every one of
        /// ours still sending or failed, and the newest one we sent.
        var showsDelivery: Bool
    }

    struct Row: Identifiable {
        enum Kind {
            case separator(Date)
            case message(ChatMessage, Place)
            /// What changed in the conversation: a centred caption.
            case event(ChatMessage)
            /// "X new messages": what came in while you were reading
            /// further up starts below it.
            case unread(Int)
        }
        let id: String
        let kind: Kind
    }

    /// Messages from others at and after `from` (the first that came in
    /// while you were reading further up).
    static func unreadCount(_ messages: [ChatMessage], from: String?) -> Int {
        guard let from, let start = messages.firstIndex(where: { $0.id == from }) else { return 0 }
        return messages[start...].filter { !$0.isMine && !$0.isEvent }.count
    }

    static func rows(
        _ messages: [ChatMessage], unreadFrom: String? = nil, calendar: Calendar = .current
    ) -> [Row] {
        let unread = unreadCount(messages, from: unreadFrom)
        let newestSentMine = messages.lastIndex { $0.isMine && $0.status == .sent }
        var rows: [Row] = []
        for (index, message) in messages.enumerated() {
            let previous = index > 0 ? messages[index - 1] : nil
            let next = index + 1 < messages.count ? messages[index + 1] : nil
            let separated = needsSeparator(before: message, after: previous, calendar: calendar)
            if separated {
                rows.append(
                    Row(
                        id: "separator-\(message.id)",
                        kind: .separator(Date(unixMilliseconds: message.sentAt))))
            }
            if message.isEvent {
                if unread > 0, message.id == unreadFrom {
                    rows.append(Row(id: "unread", kind: .unread(unread)))
                }
                rows.append(Row(id: message.id, kind: .event(message)))
                continue
            }
            let starts = separated || !sameGroup(previous, message)
            let ends =
                next.map {
                    needsSeparator(before: $0, after: message, calendar: calendar)
                        || !sameGroup(message, $0)
                } ?? true
            let place = Place(
                startsGroup: starts,
                endsGroup: ends,
                showsAuthor: starts && !message.isMine,
                showsDelivery: message.isMine
                    && (message.status != .sent || index == newestSentMine)
            )
            if unread > 0, message.id == unreadFrom {
                rows.append(Row(id: "unread", kind: .unread(unread)))
            }
            rows.append(Row(id: message.id, kind: .message(message, place)))
        }
        return rows
    }

    static func needsSeparator(
        before message: ChatMessage, after previous: ChatMessage?, calendar: Calendar
    ) -> Bool {
        guard let previous else { return true }
        let (a, b) = (Date(unixMilliseconds: previous.sentAt), Date(unixMilliseconds: message.sentAt))
        return !calendar.isDate(a, inSameDayAs: b) || message.sentAt - previous.sentAt > separatorGap
    }

    static func sameGroup(_ a: ChatMessage?, _ b: ChatMessage) -> Bool {
        guard let a, !a.isEvent, !b.isEvent else { return false }
        let sameAuthor =
            a.isMine == b.isMine
            && (a.authorId.isEmpty || b.authorId.isEmpty
                ? a.author == b.author : a.authorId == b.authorId)
        return sameAuthor && b.sentAt - a.sentAt <= groupGap
    }
}

/// Opens a conversation at its newest message. On iOS 18 only the first
/// position is anchored: anchoring size changes too pulls you to the end
/// whenever a message arrives, even while you read further up.
private struct OpensAtBottom: ViewModifier {
    func body(content: Content) -> some View {
        if #available(iOS 18, macOS 15, *) {
            content.defaultScrollAnchor(.bottom, for: .initialOffset)
        } else {
            content.defaultScrollAnchor(.bottom)
        }
    }
}

/// Reports whether the end of the transcript is in view, from the scroll
/// position (iOS 18). Within 40 points of the end counts as there.
private struct BottomTracking: ViewModifier {
    let reached: (Bool) -> Void

    func body(content: Content) -> some View {
        if #available(iOS 18, macOS 15, *) {
            content.onScrollGeometryChange(for: Bool.self) { geometry in
                geometry.contentSize.height - geometry.visibleRect.maxY < 40
            } action: { _, atEnd in
                reached(atEnd)
            }
        } else {
            content
        }
    }
}

private struct ConnectionBanner: View {
    let state: ConnectionState
    /// Why opening the room failed, if it did.
    let problem: String?
    let reconnect: () -> Void

    var body: some View {
        switch state {
        case .connected:
            if let problem {
                bar(ForgeNotice(problem, systemImage: "exclamationmark.triangle"))
            }
        case .connecting:
            bar(ForgeNotice("Connecting…", systemImage: "antenna.radiowaves.left.and.right", tone: .info))
        case .reconnecting:
            bar(ForgeNotice(
                "Reconnecting… Messages you send now wait and go out when the connection is back.",
                systemImage: "wifi.exclamationmark"))
        case .closed:
            bar(ForgeNotice(
                problem ?? String(localized: "Not connected"), systemImage: "wifi.slash",
                action: ForgeStateAction("Reconnect", identifier: "chat.reconnect", action: reconnect)))
        }
    }

    private func bar(_ notice: ForgeNotice) -> some View {
        notice
            .relayPassiveNotice()
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
    }
}

/// The text field and send button, pinned above the keyboard, with a bar
/// for the message being answered or edited.
private struct Composer: View {
    enum Context {
        case replying(ChatMessage)
        case editing(ChatMessage)
    }

    @Binding var draft: String
    var focused: FocusState<Bool>.Binding
    let context: Context?
    let problem: String?
    let staged: [StagedFile]
    let recorder: ForgeAudioRecorder
    let cancel: () -> Void
    let pickPhotos: () -> Void
    let pickFiles: () -> Void
    let unstage: (StagedFile) -> Void
    let startRecording: () -> Void
    let cancelRecording: () -> Void
    let sendRecording: () -> Void
    let send: () -> Void

    private var empty: Bool {
        draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && (isEditing || staged.isEmpty)
    }

    /// How far the text is over Rust's limit, counted as Rust counts
    /// (Unicode scalars of the trimmed text, so an emoji may count as more
    /// than one); 0 when it fits.
    private var overLimit: Int {
        let count = draft.trimmingCharacters(in: .whitespacesAndNewlines).unicodeScalars.count
        return max(0, count - MAX_MESSAGE_CHARS_SWIFT)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let problem {
                ForgeNotice(problem, systemImage: "exclamationmark.circle")
            }
            if overLimit > 0 {
                ForgeNotice(
                    String(localized: "A message can be up to \(MAX_MESSAGE_CHARS_SWIFT) characters. Remove \(overLimit) to send it."),
                    systemImage: "exclamationmark.circle")
                    .accessibilityIdentifier("chat.tooLong")
            }
            if let context {
                contextBar(context)
            }
            if !staged.isEmpty && !isEditing {
                StagedFilesBar(files: staged, remove: unstage)
            }
            if recorder.isRecording {
                RecordingBar(recorder: recorder, cancel: cancelRecording, send: sendRecording)
            } else {
                editor
            }
        }
        .padding(.horizontal)
        .padding(.vertical, 8)
        .relayFloatingBar()
    }

    /// Nothing to send yet: the send button becomes the microphone.
    private var offersRecording: Bool { empty && !isEditing && staged.isEmpty }

    private var editor: some View {
        HStack(alignment: .bottom, spacing: 8) {
            if !isEditing {
                Menu {
                    Button("Photo", systemImage: "photo.on.rectangle", action: pickPhotos)
                        .accessibilityIdentifier("chat.attachPhoto")
                    Button("Document", systemImage: "doc", action: pickFiles)
                        .accessibilityIdentifier("chat.attachDocument")
                } label: {
                    Label("Attach", systemImage: "plus.circle.fill")
                        .labelStyle(.iconOnly)
                        .font(.title)
                        .foregroundStyle(.secondary)
                }
                .disabled(staged.count >= MAX_ATTACHMENTS_PER_MESSAGE_SWIFT)
                .accessibilityIdentifier("chat.attach")
            }
            TextField("Message", text: $draft, axis: .vertical)
                .lineLimit(1...6)
                .focused(focused)
                .accessibilityIdentifier("chat.composer")
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .overlay {
                    RoundedRectangle(cornerRadius: 18, style: .continuous)
                        .strokeBorder(.quaternary)
                }
            if offersRecording {
                Button("Record Voice Message", systemImage: "mic.circle.fill", action: startRecording)
                    .labelStyle(.iconOnly)
                    .font(.title)
                    .accessibilityIdentifier("chat.record")
            } else {
                Button(isEditing ? "Save" : "Send", systemImage: isEditing ? "checkmark.circle.fill" : "arrow.up.circle.fill", action: send)
                    .labelStyle(.iconOnly)
                    .font(.title)
                    .disabled(empty || overLimit > 0)
                    .keyboardShortcut(.return, modifiers: .command)
                    .accessibilityIdentifier("chat.send")
            }
        }
    }

    private var isEditing: Bool {
        if case .editing = context { return true }
        return false
    }

    private func contextBar(_ context: Context) -> some View {
        HStack(spacing: 8) {
            Rectangle().fill(.tint).frame(width: 3)
            VStack(alignment: .leading, spacing: 1) {
                switch context {
                case .replying(let message):
                    Text("Replying to \(message.isMine ? String(localized: "yourself") : message.author)")
                        .font(.caption.bold())
                    Text(message.summary).font(.caption).lineLimit(1)
                case .editing(let message):
                    Text("Editing message").font(.caption.bold())
                    Text(message.body).font(.caption).lineLimit(1)
                }
            }
            .foregroundStyle(.secondary)
            Spacer()
            Button("Cancel", systemImage: "xmark.circle.fill", action: cancel)
                .labelStyle(.iconOnly)
                .foregroundStyle(.secondary)
                .accessibilityIdentifier("chat.cancelContext")
        }
        .frame(maxHeight: 36)
    }
}

/// Shown instead of the text field while recording: discard, the time so
/// far with a live level meter, and send.
private struct RecordingBar: View {
    let recorder: ForgeAudioRecorder
    let cancel: () -> Void
    let send: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Button("Discard Recording", systemImage: "trash", role: .destructive, action: cancel)
                .labelStyle(.iconOnly)
                .font(.title3)
                .accessibilityIdentifier("chat.discardRecording")
            Circle().fill(.red).frame(width: 10, height: 10)
            Text(AttachmentFiles.timeLabel(recorder.elapsed))
                .font(.body.monospacedDigit())
            WaveformView(bars: Array(recorder.levels.suffix(40)), progress: 0, onMine: false)
                .frame(height: 28)
            Button("Send Voice Message", systemImage: "arrow.up.circle.fill", action: send)
                .labelStyle(.iconOnly)
                .font(.title)
                .accessibilityIdentifier("chat.sendRecording")
        }
        .padding(.vertical, 4)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(String(localized: "Recording, \(AttachmentFiles.timeLabel(recorder.elapsed))"))
    }
}

private struct MessageBubble: View {
    let model: ChatModel
    let message: ChatMessage
    let place: Transcript.Place
    let delivery: ChatDelivery?
    let quoted: Quote?
    let highlighted: Bool
    let actions: BubbleActions
    @Environment(\.forgeTheme) private var theme

    private var live: Bool { message.status == .sent && !message.deleted }

    var body: some View {
        HStack {
            if message.isMine { Spacer(minLength: 48) }
            VStack(alignment: message.isMine ? .trailing : .leading, spacing: 2) {
                if place.showsAuthor {
                    Text(message.author)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 12)
                }
                bubble
                    .overlay {
                        if highlighted {
                            RoundedRectangle(cornerRadius: 18, style: .continuous)
                                .strokeBorder(Color.yellow, lineWidth: 3)
                        }
                    }
                    .contextMenu { menu }
                if !message.reactions.isEmpty && !message.deleted {
                    ReactionsRow(reactions: message.reactions, react: actions.react)
                }
                if delivery != nil || (message.edited && !message.deleted) || model.deleting.contains(message.id) {
                    HStack(spacing: 4) {
                        if message.edited && !message.deleted {
                            Text("Edited").font(.caption2).foregroundStyle(.secondary)
                        }
                        if model.deleting.contains(message.id) {
                            ForgeStatus("Deleting…", tone: .info)
                                .font(.caption2)
                                .accessibilityIdentifier("chat.deleting")
                        } else if let delivery {
                            DeliveryLabel(delivery: delivery, groupText: groupDeliveryText)
                        }
                    }
                    .padding(.horizontal, 4)
                }
            }
            if !message.isMine { Spacer(minLength: 48) }
        }
        .padding(.top, place.startsGroup ? 6 : 0)
        .contentShape(Rectangle())
        .onTapGesture {
            if message.status == .failed { actions.retry() }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(accessibilityText)
        .accessibilityHint(message.status == .failed ? "Double-tap to send again" : "")
        .accessibilityActions {
            if live {
                Button("Reply", action: actions.reply)
                if changeable {
                    ForEach(quickReactions, id: \.self) { emoji in
                        Button("React \(emoji)") { actions.react(emoji) }
                    }
                }
            }
            if message.isMine && live && changeable { Button("Edit", action: actions.edit) }
            if unsendable { Button("Delete", action: actions.delete) }
            if !message.deleted {
                ForEach(Array(message.attachments.filter(\.isAudio).enumerated()), id: \.offset) {
                    _, attachment in
                    Button("Play Voice Message") { actions.play(attachment) }
                }
            }
        }
    }

    @ViewBuilder private var bubble: some View {
        if message.deleted {
            Text("This message was deleted")
                .italic()
                .foregroundStyle(.secondary)
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .overlay {
                    RoundedRectangle(cornerRadius: 18, style: .continuous)
                        .strokeBorder(.quaternary)
                }
        } else {
            VStack(alignment: .leading, spacing: 4) {
                if let quoted {
                    QuoteView(quote: quoted, onMine: message.isMine)
                        .onTapGesture { actions.jump(quoted.id) }
                }
                if !message.attachments.isEmpty {
                    AttachmentsView(
                        model: model, attachments: message.attachments, onMine: message.isMine,
                        open: actions.open, play: actions.play)
                }
                if !message.body.isEmpty {
                    Text(message.body)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .foregroundStyle(ink)
            .background(
                RoundedRectangle(cornerRadius: 18, style: .continuous).fill(fill)
            )
        }
    }

    @ViewBuilder private var menu: some View {
        if live {
            if changeable {
                ControlGroup {
                    ForEach(quickReactions, id: \.self) { emoji in
                        Button(emoji) { actions.react(emoji) }
                    }
                }
                .controlGroupStyle(.palette)
            }
            Button("Reply", systemImage: "arrowshape.turn.up.left", action: actions.reply)
        }
        if !message.deleted && !message.body.isEmpty {
            Button("Copy", systemImage: "doc.on.doc") { copy(message.body) }
        }
        if !message.deleted {
            ForEach(Array(message.attachments.filter { !$0.isAudio }.enumerated()), id: \.offset) {
                _, attachment in
                Button(
                    attachment.isImage
                        ? String(localized: "Open Photo")
                        : String(localized: "Open \(attachment.name)"),
                    systemImage: attachment.isImage ? "photo" : attachment.isFolder ? "folder" : "doc"
                ) { actions.open(attachment) }
            }
        }
        if message.isMine && live && changeable {
            Button("Edit", systemImage: "pencil", action: actions.edit)
        }
        if message.status == .failed {
            Button("Try Again", systemImage: "arrow.clockwise", action: actions.retry)
        }
        if unsendable {
            Button("Delete", systemImage: "trash", role: .destructive, action: actions.delete)
        }
    }

    /// A trusted device's conversation goes through Relay's outbox, which
    /// can't yet edit, react to or take back a delivered message (Rust
    /// refuses, and for a delete says "Sign up first."), so the menu leaves
    /// those out there. Android does the same (relay-android.md).
    private var inDeviceConversation: Bool {
        message.conversationId.hasPrefix(deviceConversationPrefix)
            || ChatModel.isGroup(message.conversationId)
    }

    /// Whether Edit and reactions are offered.
    private var changeable: Bool { !inDeviceConversation }

    /// Whether Delete is offered: ours, and in a device's conversation only
    /// when it never went out.
    private var unsendable: Bool {
        message.isMine && !message.deleted
            && (!inDeviceConversation || message.status == .failed)
    }

    private var fill: Color {
        guard message.isMine else { return .incomingBubble }
        // Sending keeps the full accent: at 60% the text fell to 2.8:1, and
        // the delivery caption already says Sending.
        return message.status == .failed ? theme.colors.tone(.danger).solid : theme.colors.accent.solid
    }

    /// Text on the bubble: onAccent (white in light mode, midnight in dark)
    /// on ours, the danger tone's on a failed one.
    private var ink: Color {
        guard message.isMine else { return .primary }
        return message.status == .failed ? theme.colors.tone(.danger).onSolid : theme.colors.accent.onSolid
    }

    private var accessibilityText: String {
        let who = message.isMine ? String(localized: "You") : message.author
        let time = Date(unixMilliseconds: message.sentAt).formatted(date: .omitted, time: .shortened)
        if message.deleted { return "\(who), message deleted, \(time)" }
        var text = "\(who)"
        if let quoted {
            text += ", replying to \(quoted.original?.author ?? String(localized: "a message"))"
        }
        if !message.body.isEmpty { text += ", \(message.body)" }
        for attachment in message.attachments {
            text +=
                attachment.isImage
                ? ", photo" : attachment.isAudio ? ", voice message" : ", document \(attachment.name)"
        }
        text += ", \(time)"
        if message.edited { text += ", edited" }
        for reaction in message.reactions {
            text += ", \(reaction.emoji) \(reaction.count)"
        }
        if model.deleting.contains(message.id) {
            text += ", deleting"
        } else if let delivery {
            text += ", \(groupDeliveryText ?? DeliveryLabel.text(delivery))"
        }
        return text
    }

    /// In a group, how many members have it ("Delivered to 2 of 3"), for
    /// the label and VoiceOver alike.
    private var groupDeliveryText: String? {
        guard delivery == .sent || delivery == .sending else { return nil }
        return model.groupDelivery(message)
    }
}

/// The quoted message at the top of a reply's bubble. Tap to scroll to it.
private struct QuoteView: View {
    let quote: Quote
    /// Drawn on our own (tinted) bubble.
    let onMine: Bool
    @Environment(\.forgeTheme) private var theme

    var body: some View {
        HStack(spacing: 6) {
            Rectangle()
                .fill(onMine ? AnyShapeStyle(.foreground.opacity(0.8)) : AnyShapeStyle(theme.colors.accent.solid))
                .frame(width: 3)
            VStack(alignment: .leading, spacing: 1) {
                Text(author).font(.caption.bold())
                Text(text).font(.caption).lineLimit(2)
            }
            // Full strength on our bubble: dimmed it fell below 4.5:1.
            .opacity(onMine ? 1 : 0.85)
        }
        .padding(6)
        .background { RelayInset(onMine: onMine) }
        .accessibilityAddTraits(.isButton)
    }

    private var author: String {
        guard let original = quote.original else { return String(localized: "Reply") }
        return original.isMine ? String(localized: "You") : original.author
    }

    private var text: String {
        guard let original = quote.original else { return String(localized: "Original message not loaded") }
        return original.deleted ? String(localized: "This message was deleted") : original.summary
    }
}

/// The reactions under a bubble. Tap one to add or remove yours.
private struct ReactionsRow: View {
    let reactions: [ChatReaction]
    let react: (String) -> Void

    var body: some View {
        HStack(spacing: 4) {
            ForEach(reactions, id: \.emoji) { reaction in
                // A chip that is on while one of the reactions is yours;
                // tapping adds or takes back yours (Rust decides).
                Toggle(isOn: Binding(get: { reaction.mine }, set: { _ in react(reaction.emoji) })) {
                    Text("\(reaction.emoji) \(reaction.count)")
                        .font(.caption)
                }
                .toggleStyle(.forgeChoice)
                .controlSize(.small)
                .accessibilityLabel("\(reaction.emoji), \(reaction.count)\(reaction.mine ? ", including you" : "")")
                .accessibilityIdentifier("chat.reaction.\(reaction.emoji)")
            }
        }
        .padding(.horizontal, 4)
    }
}

/// Searches this iPhone's messages (Rust's SQLite full-text index) in one
/// conversation; picking a result scrolls to it.
private struct MessageSearchSheet: View {
    let model: ChatModel
    let conversationId: String
    let picked: (ChatMessage) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var results: [ChatMessage] = []
    /// The words `results` answer. Until they match `query`, the search is
    /// still running: show a spinner, never "No Results".
    @State private var resultsFor = ""

    var body: some View {
        NavigationStack {
            List(results, id: \.id) { message in
                Button {
                    picked(message)
                } label: {
                    SearchResultRow(message: message, roomTitle: nil, query: query)
                }
                .buttonStyle(.plain)
            }
            .listStyle(.plain)
            .overlay {
                if !query.isEmpty && results.isEmpty {
                    if resultsFor == query {
                        ForgeStateView.noResults(for: query)
                    } else {
                        ForgeStateView.loading()
                    }
                }
            }
            .searchable(text: $query, prompt: "Search messages")
            .task(id: query) {
                try? await Task.sleep(for: .milliseconds(200))
                guard !Task.isCancelled else { return }
                let found = await model.search(query, in: conversationId)
                // A newer query replaced this one: its answer is stale.
                guard !Task.isCancelled else { return }
                results = found
                resultsFor = query
            }
            .navigationTitle("Search")
            #if os(iOS)
                .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}

/// One search hit: who, when, the text, and (across rooms) where.
struct SearchResultRow: View {
    let message: ChatMessage
    let roomTitle: String?
    let query: String

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(alignment: .firstTextBaseline) {
                Text(roomTitle ?? (message.isMine ? String(localized: "You") : message.author))
                    .font(.headline)
                Spacer()
                Text(Date(unixMilliseconds: message.sentAt).chatListLabel)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
            Text(highlighted)
            .font(.subheadline)
            .foregroundStyle(.secondary)
            .lineLimit(3)
        }
        .contentShape(Rectangle())
    }

    /// The body (after the author, across rooms) with the words that
    /// matched in bold.
    private var highlighted: AttributedString {
        let author = message.isMine ? String(localized: "You") : message.author
        var text = AttributedString(roomTitle == nil ? message.body : "\(author): \(message.body)")
        let words = query.split(whereSeparator: \.isWhitespace).map(String.init)
        for word in words where !word.isEmpty {
            var searchStart = text.startIndex
            while let range = text[searchStart...].range(
                of: word, options: [.caseInsensitive, .diacriticInsensitive])
            {
                text[range].inlinePresentationIntent = .stronglyEmphasized
                searchStart = range.upperBound
            }
        }
        return text
    }
}

private struct DeliveryLabel: View {
    let delivery: ChatDelivery
    /// "Delivered to 2 of 3" in a group chat, instead of the plain words.
    var groupText: String? = nil

    var body: some View {
        Text(groupText ?? Self.text(delivery))
            .font(.caption2)
            .foregroundStyle(delivery == .failed ? Color.red : Color.secondary)
            .padding(.horizontal, 4)
    }

    static func text(_ delivery: ChatDelivery) -> String {
        switch delivery {
        case .sending: return String(localized: "Sending…")
        // Its device couldn't be reached: it collects it from its mailbox.
        case .inMailbox: return String(localized: "In the Mailbox")
        case .sent: return String(localized: "Delivered")
        case .read: return String(localized: "Read")
        case .failed: return String(localized: "Not Delivered. Tap to Try Again.")
        }
    }
}

private func copy(_ text: String) {
    #if canImport(UIKit)
        UIPasteboard.general.string = text
    #elseif canImport(AppKit)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    #endif
}

extension Color {
    /// Others' bubbles: the grey Messages uses, in light and dark mode.
    static var incomingBubble: Color {
        #if canImport(UIKit)
            Color(uiColor: .systemGray5)
        #else
            Color.secondary.opacity(0.2)
        #endif
    }
}

extension Date {
    /// A transcript separator: "Today 14:05", "Yesterday 09:12", or the
    /// date and time.
    var transcriptLabel: String {
        let time = formatted(date: .omitted, time: .shortened)
        let calendar = Calendar.current
        if calendar.isDateInToday(self) { return String(localized: "Today \(time)") }
        if calendar.isDateInYesterday(self) { return String(localized: "Yesterday \(time)") }
        return formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated).hour().minute())
    }
}
