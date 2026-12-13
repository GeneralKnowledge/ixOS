@preconcurrency import RelayFFI
import Foundation
import Observation

/// The microphone and voice the companion uses. Device Lab passes the
/// iPhone's (its `PhoneVoice`: on-device speech recognition, echo
/// cancellation so people can talk over it); without one the companion
/// takes typed lines and shows its replies.
@MainActor
public protocol CompanionVoice: AnyObject {
    /// Asks for the microphone and speech recognition, then listens.
    func start() async throws
    func stop()
    /// What recognition has heard since the last `clearHeard()`, and when
    /// that last changed.
    var heard: String { get }
    var heardChangedAt: Date? { get }
    func clearHeard()
    /// The microphone's level, 0 to 1.
    var level: Float { get }
    /// Reads `text` aloud after anything queued; `stopSpeaking` drops it all.
    func speak(_ text: String)
    func stopSpeaking()
    var isSpeaking: Bool { get }
    /// Whether what is said stays on the phone.
    var recognitionOnDevice: Bool { get }
    /// Why listening broke down for good, once it has (a call took the
    /// audio, say); the session then ends.
    var problem: String? { get }
}

/// The companion's presentation state (Rust: `rust/src/chat/companion.rs`
/// decides when it answers, speaks up, is interrupted and stops). This
/// model feeds it what the microphone hears and hands its sentences to the
/// voice, ten times a second while a session is on.
@Observable
@MainActor
public final class CompanionModel {
    public private(set) var snapshot: CompanionSnapshot
    /// What recognition is hearing now (not yet a finished line).
    public private(set) var hearing = ""
    public private(set) var level: Float = 0
    public private(set) var error: String?
    /// The page shown in the workspace sheet, if one is open.
    public private(set) var workspace: WorkspacePage?
    /// A workspace call waiting for the person's yes or no.
    public private(set) var confirmation: WorkspaceConfirmation?
    public private(set) var notes: [String] = []
    /// The next finished line is addressed to the companion (the Talk to
    /// It button), even without its name.
    public var addressNext = false
    /// Start is waiting for the microphone (and the permission prompts).
    public private(set) var starting = false

    public var hasVoice: Bool { voice != nil }
    public var recognitionOnDevice: Bool { voice?.recognitionOnDevice ?? true }

    private let core: CompanionCore
    private let voice: CompanionVoice?
    @ObservationIgnored private var loop: Task<Void, Never>?
    /// Bumped by `stop`, so a Start still waiting for permission gives up.
    @ObservationIgnored private var session = 0
    @ObservationIgnored private var turnWasActive = false
    @ObservationIgnored private var talkedOver = false
    /// Replies to the page for calls the person is deciding, by call id.
    @ObservationIgnored private var waitingReplies: [String: (String) -> Void] = [:]

    public init(core: CompanionCore, voice: CompanionVoice?) {
        self.core = core
        self.voice = voice
        snapshot = core.snapshot()
    }

    public var isOn: Bool { snapshot.listening }

    /// Starts a listening session: Rust first, then the microphone. The
    /// session goes on with the phone locked until `stop` (iOS shows the
    /// microphone indicator meanwhile).
    public func start(mode: CompanionMode) {
        guard !snapshot.listening, !starting else { return }
        error = nil
        core.start(mode: mode)
        guard let voice else { return begin() }
        starting = true
        let current = session
        Task { [weak self] in
            do {
                try await voice.start()
            } catch {
                guard let self else { return }
                self.starting = false
                self.core.end()
                self.error = error.localizedDescription
                self.refresh()
                return
            }
            guard let self, current == self.session else {
                voice.stop()
                return
            }
            self.starting = false
            voice.clearHeard()
            self.begin()
        }
    }

    /// The session is on: poll the voice and Rust until `stop`.
    private func begin() {
        turnWasActive = false
        talkedOver = false
        refresh()
        loop?.cancel()
        loop = Task { [weak self] in
            while !Task.isCancelled {
                self?.tick()
                // swift-only: the poll period; Rust's timing rules use the
                // timestamps passed in, not this rate.
                try? await Task.sleep(for: .milliseconds(100))
            }
        }
    }

    /// Ends the session: the model's answer and the observer stop in Rust,
    /// the voice stops, and the microphone is released.
    public func stop() {
        session += 1
        starting = false
        loop?.cancel()
        loop = nil
        core.end()
        voice?.stopSpeaking()
        voice?.stop()
        hearing = ""
        level = 0
        addressNext = false
        refresh()
    }

    public func setMode(_ mode: CompanionMode) {
        core.setMode(mode: mode)
        refresh()
    }

    public func setName(_ name: String) {
        core.setName(name: name)
        refresh()
    }

    /// A typed line, as if said (no voice, or a noisy room).
    public func say(_ text: String) {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        if snapshot.turnActive { core.speechStarted(nowMs: Self.now()) }
        core.heard(text: trimmed, speaker: "you", confidence: 1, addressed: addressNext, nowMs: Self.now())
        addressNext = false
        refresh()
    }

    public func refresh() {
        let next = core.snapshot()
        if next != snapshot { snapshot = next }
        let nextNotes = core.notes()
        if nextNotes != notes { notes = nextNotes }
    }

    private func tick() {
        let now = Self.now()
        if let problem = voice?.problem {
            stop()
            error = problem
            return
        }
        if let voice {
            level = voice.level
            let heard = voice.heard
            if hearing != heard { hearing = heard }
            // During its turn, words that aren't its own voice coming back
            // cut it off: Rust stops the model, not only the voice.
            if snapshot.turnActive, !talkedOver, !heard.isEmpty,
                core.hearing(partial: heard, nowMs: now)
            {
                talkedOver = true
            }
        }
        core.tick(nowMs: now)
        let speech = core.takeSpeech()
        if speech.stop { voice?.stopSpeaking() }
        for sentence in speech.sentences { voice?.speak(sentence) }
        if !(voice?.isSpeaking ?? false) { core.speechFinished(nowMs: now) }
        refresh()

        if turnWasActive, !snapshot.turnActive {
            // Its turn is over. What the microphone heard meanwhile was its
            // own voice, unless someone spoke over it.
            if !talkedOver { voice?.clearHeard() }
            talkedOver = false
        }
        turnWasActive = snapshot.turnActive
        guard let voice, !snapshot.turnActive || talkedOver else { return }
        let heard = voice.heard
        let silence = voice.heardChangedAt.map { Int64(Date().timeIntervalSince($0) * 1000) } ?? 0
        guard core.utteranceFinished(text: heard, silenceMs: silence) else { return }
        voice.clearHeard()
        hearing = ""
        // No speaker separation yet: everyone is one guessed speaker.
        core.heard(text: heard, speaker: "speaker 1", confidence: 0.3, addressed: addressNext, nowMs: now)
        addressNext = false
        talkedOver = false
        refresh()
    }

    // MARK: Workspaces

    /// Opens the live summary page in the workspace sheet.
    public func openSummary() {
        workspace = core.openSummaryWorkspace(nowMs: Self.now())
    }

    public func closeWorkspace() {
        guard let workspace else { return }
        core.closeWorkspace(workspace: workspace.id)
        for (_, reply) in waitingReplies {
            reply(#"{"status":"refused","reason":"the page was closed"}"#)
        }
        waitingReplies = [:]
        confirmation = nil
        self.workspace = nil
    }

    /// A message the page posted (as JSON). Rust checks it against the
    /// workspace's tools and grants; `reply` gets the JSON the page's
    /// promise resolves with, after the person answers when Rust asks.
    public func pageMessage(_ json: String, from workspaceId: String, reply: @escaping (String) -> Void) {
        let answer = core.workspaceMessage(workspace: workspaceId, message: json, nowMs: Self.now())
        refresh()
        guard let ask = WorkspaceConfirmation(reply: answer, workspace: workspaceId) else {
            reply(answer)
            return
        }
        // One question at a time: a second ask while one is showing is
        // declined rather than queued behind it.
        if confirmation != nil {
            reply(core.workspaceConfirm(workspace: workspaceId, id: ask.id, allowed: false))
            return
        }
        waitingReplies[ask.id] = reply
        confirmation = ask
    }

    /// The person's answer on the native confirmation.
    public func answer(_ ask: WorkspaceConfirmation, allowed: Bool) {
        let result = core.workspaceConfirm(workspace: ask.workspace, id: ask.id, allowed: allowed)
        waitingReplies.removeValue(forKey: ask.id)?(result)
        if confirmation?.id == ask.id { confirmation = nil }
        refresh()
    }

    static func now() -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) }
}

/// A call a page made that Rust wants the person to confirm, in Rust's
/// words (the tool's purpose and checked arguments), never the page's.
public struct WorkspaceConfirmation: Identifiable, Equatable {
    public let id: String
    public let workspace: String
    public let tool: String
    public let purpose: String
    public let arguments: String

    /// Reads Rust's `needs_person` reply; nil for any other reply.
    init?(reply: String, workspace: String) {
        guard let data = reply.data(using: .utf8),
            let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
            object["status"] as? String == "needs_person",
            let id = object["id"] as? String,
            let what = object["what"] as? [String: Any]
        else { return nil }
        self.id = id
        self.workspace = workspace
        tool = what["tool"] as? String ?? "?"
        purpose = what["purpose"] as? String ?? ""
        if let args = what["args"],
            let data = try? JSONSerialization.data(withJSONObject: args, options: [.sortedKeys]),
            let text = String(data: data, encoding: .utf8)
        {
            arguments = text
        } else {
            arguments = "{}"
        }
    }
}
