@preconcurrency import ForgeFFI
import Foundation
import Observation

/// The phone's microphone and voice, as Talk uses them (PhoneVoice.swift is
/// the iPhone's: on-device speech recognition and the best installed voice,
/// with echo cancellation so you can talk over it).
@MainActor
public protocol VoiceIO: AnyObject {
    /// Asks for the microphone and speech recognition, then starts listening.
    func start() async throws
    func stop()
    /// What speech recognition has heard since the last `clearHeard()`.
    var heard: String { get }
    /// When `heard` began, and when it last changed.
    var heardStartedAt: Date? { get }
    var heardChangedAt: Date? { get }
    func clearHeard()
    /// The microphone's level, 0 to 1, for the screen.
    var level: Float { get }
    /// Reads `text` aloud after anything already queued.
    func speak(_ text: String)
    /// Stops reading at once and drops the queue.
    func stopSpeaking()
    var isSpeaking: Bool { get }
    /// The voice reading replies, and whether recognition stays on the phone.
    var voiceName: String { get }
    var recognitionOnDevice: Bool { get }
    /// Why listening broke down for good, once it has; Talk then ends.
    var problem: String? { get }
}

/// Why Bonsai couldn't start a voice job, in words Talk can say.
public struct BonsaiJobFailure: Error {
    public let message: String
    public init(_ message: String) { self.message = message }
}

/// Bonsai Harness as Talk drives it by voice (BonsaiHarnessModel on the
/// phone): Talk hands Bonsai a project, and reads its plan as it changes.
@MainActor
public protocol BonsaiJobs: AnyObject {
    /// The harness's plan, as of the last `refresh()`.
    var plan: HarnessPlan? { get }
    /// The Python Lab project that plan belongs to.
    var planProject: String? { get }
    var isRunning: Bool { get }
    /// Why the last call failed, if it did.
    var error: String? { get }
    func refresh()
    /// Starts Bonsai planning `request` in a new Python Lab project named
    /// after `project`. Returns the project's actual name (a number is
    /// added if the name is taken), or why it couldn't start.
    func startVoiceJob(request: String, project: String) -> Result<String, BonsaiJobFailure>
    func continuePlan()
    func discardPlan()
    func answerPlan(with answer: String)
    func stop()
}

/// Talk: a hands-free spoken conversation with one of AI Lab's models
/// (rust/src/voice_chat.rs). Rust keeps the conversation, decides when you
/// have finished, when it may cut in and when a reply wraps up; this loop
/// moves words between Rust and the phone's microphone and voice.
@MainActor
@Observable
public final class VoiceChatModel {
    /// A model Talk can use.
    public struct Choice: Identifiable {
        public let id: String
        public let name: String
        public let make: () -> AiModel
        public init(id: String, name: String, make: @escaping () -> AiModel) {
            self.id = id
            self.name = name
            self.make = make
        }
    }

    public enum Phase: Equatable {
        /// Not listening.
        case off
        case listening
        /// You've finished; the model hasn't said anything yet.
        case thinking
        case speaking
    }

    public let choices: [Choice]
    public private(set) var choiceID: String
    public private(set) var snapshot: VoiceChatSnapshot
    public private(set) var phase: Phase = .off
    /// What the microphone is hearing now (before it becomes a turn).
    public private(set) var hearing = ""
    public private(set) var level: Float = 0
    public private(set) var error: String?
    /// How often you talked over it, and it cut in on you, this conversation.
    public private(set) var bargeIns = 0
    public private(set) var cutIns = 0
    public private(set) var speakUps = 0
    /// Whether it may speak up on its own after a quiet spell.
    public var speaksUp = true
    /// What Talk has said about Bonsai's job, newest last.
    public private(set) var jobLines: [String] = []
    public private(set) var jobPhase: VoiceJobPhase = .idle
    /// The plan of the job Talk handed Bonsai, while it runs.
    public private(set) var jobPlan: HarnessPlan?

    @ObservationIgnored private let io: VoiceIO
    /// Bonsai Harness, for handing it projects by voice (set by the screen
    /// that owns both).
    @ObservationIgnored public weak var bonsai: BonsaiJobs?
    @ObservationIgnored private let job = VoiceJob()
    /// The model Talk used before a job switched it to Apple's.
    @ObservationIgnored private var choiceBeforeJob: String?
    /// Apple's model couldn't stand in while Bonsai works, so ordinary
    /// turns wait until the job ends.
    @ObservationIgnored private var quietWhileBonsaiWorks = false
    /// What Talk said about the job lately, for telling echo from you.
    @ObservationIgnored private var jobSaid = ""
    @ObservationIgnored private var chats: [String: VoiceChat] = [:]
    @ObservationIgnored private var chat: VoiceChat
    @ObservationIgnored private var loop: Task<Void, Never>?
    /// Whether the model was answering or speaking at the last tick.
    @ObservationIgnored private var wasTalking = false
    /// You spoke over the current reply: what was heard is yours, not echo.
    @ObservationIgnored private var bargedIn = false
    /// The reply being read now, for telling echo from you.
    @ObservationIgnored private var beingSaid = ""
    /// The last time anyone said anything, for speaking up after a quiet
    /// spell.
    @ObservationIgnored private var lastSound = Date()
    /// Bumped by `end`, so a Start still waiting for permission when Talk
    /// ended doesn't turn the microphone on afterwards.
    @ObservationIgnored private var session = 0
    @ObservationIgnored private var backgroundObserver: NSObjectProtocol?

    public init(io: VoiceIO, choices: [Choice]) {
        precondition(!choices.isEmpty)
        self.io = io
        self.choices = choices
        choiceID = choices[0].id
        let chat = VoiceChat(model: choices[0].make())
        chats[choices[0].id] = chat
        self.chat = chat
        snapshot = chat.snapshot()
        // Talk never listens in the background (Device Lab may keep audio
        // running there for Pocket Library's read-aloud).
        backgroundObserver = NotificationCenter.default.addObserver(
            forName: Notification.Name("UIApplicationDidEnterBackgroundNotification"),
            object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.end() }
        }
    }

    public var isOn: Bool { phase != .off }
    public var voiceName: String { io.voiceName }
    public var recognitionOnDevice: Bool { io.recognitionOnDevice }

    /// Switches model. Each model keeps its own conversation.
    public func choose(_ id: String) {
        guard id != choiceID, let choice = choices.first(where: { $0.id == id }) else { return }
        interrupt()
        if chats[id] == nil { chats[id] = VoiceChat(model: choice.make()) }
        chat = chats[id]!
        choiceID = id
        snapshot = chat.snapshot()
        _ = chat.refreshModel()
    }

    public func start() async {
        guard loop == nil else { return }
        _ = chat.refreshModel()
        snapshot = chat.snapshot()
        guard snapshot.model.available else {
            error = snapshot.model.unavailableReason ?? "This model can't answer now."
            return
        }
        let current = session
        do {
            try await io.start()
        } catch {
            if current == session { self.error = "\(error.localizedDescription)" }
            return
        }
        guard current == session else {
            // Talk ended while this Start waited for permission.
            io.stop()
            return
        }
        guard loop == nil else { return }
        error = nil
        io.clearHeard()
        phase = .listening
        wasTalking = false
        bargedIn = false
        beingSaid = ""
        lastSound = Date()
        loop = Task { [weak self] in
            while !Task.isCancelled {
                self?.tick()
                try? await Task.sleep(for: .milliseconds(50))
            }
        }
    }

    public func end() {
        session += 1
        loop?.cancel()
        loop = nil
        interrupt()
        io.stop()
        phase = .off
        hearing = ""
        level = 0
        // A hand-over or answer still waiting for its yes isn't carried
        // into the next conversation; a job Bonsai is on is.
        job.forgetUnconfirmed()
        jobPhase = job.phase()
    }

    /// Stops the reply now (the Stop button; speaking over it does the same).
    public func interrupt() {
        chat.stop()
        io.stopSpeaking()
    }

    public func newConversation() {
        interrupt()
        chat.clear()
        job.forgetUnconfirmed()
        jobLines = []
        jobPhase = job.phase()
        if jobPhase == .idle { jobPlan = nil }
        io.clearHeard()
        bargeIns = 0
        cutIns = 0
        speakUps = 0
        lastSound = Date()
        snapshot = chat.snapshot()
    }

    /// Updates the screen without listening (the conversation while off).
    public func refresh() {
        let next = chat.snapshot()
        if next != snapshot { snapshot = next }
    }

    private func tick() {
        if let problem = io.problem {
            end()
            error = problem
            return
        }
        refresh()
        followJob()
        level = io.level
        for piece in chat.takeSpeech() {
            io.speak(piece)
        }
        let answering = snapshot.answering
        let talking = answering || io.isSpeaking
        let heard = io.heard
        if hearing != heard { hearing = heard }

        // Job lines queued since Talk last went quiet: all of them may
        // still be playing, however many there are.
        if !io.isSpeaking { jobSaid = "" }
        if talking {
            beingSaid = (snapshot.turns.last?.reply ?? "") + " " + jobSaid
            phase = io.isSpeaking ? .speaking : .thinking
            if !bargedIn, !heard.isEmpty, voiceIsBargeIn(heard: heard, beingSaid: beingSaid) {
                // You spoke over it: it stops at once, and what you're
                // saying becomes your next turn.
                bargedIn = true
                bargeIns += 1
                interrupt()
            }
            wasTalking = true
            lastSound = Date()
            return
        }

        if wasTalking {
            // The reply is over. What the microphone heard while it spoke
            // was its own voice, unless you spoke over it.
            if !bargedIn { io.clearHeard() }
            wasTalking = false
            bargedIn = false
            beingSaid = ""
        }
        phase = .listening

        let now = Date()
        if let changed = io.heardChangedAt, changed > lastSound { lastSound = changed }
        if speaksUp, !quietWhileBonsaiWorks, io.heard.isEmpty,
            chat.shouldSpeakUp(quietMs: Self.ms(now.timeIntervalSince(lastSound)))
        {
            do {
                _ = try chat.speakUp()
                speakUps += 1
                phase = .thinking
                wasTalking = true
            } catch let failure as VoiceChatError {
                error = failure.message
            } catch {
                self.error = "\(error)"
            }
            lastSound = now
            refresh()
            return
        }
        let silence = io.heardChangedAt.map { now.timeIntervalSince($0) } ?? 0
        let speaking = io.heardStartedAt.map { now.timeIntervalSince($0) } ?? 0
        let decision = voiceTurnDecision(
            heard: io.heard, silenceMs: Self.ms(silence), speakingMs: Self.ms(speaking))
        guard decision != .wait else { return }
        let words = io.heard
        io.clearHeard()
        hearing = ""
        if handToBonsai(words) { return }
        // One model at a time: no other model answers while Bonsai works.
        if quietWhileBonsaiWorks, job.phase() != .idle { return }
        do {
            _ = try chat.send(heard: words, cutIn: decision == .cutIn)
            if decision == .cutIn { cutIns += 1 }
            error = nil
            phase = .thinking
            wasTalking = true
        } catch let failure as VoiceChatError {
            error = failure.message
        } catch {
            self.error = "\(error)"
        }
        refresh()
    }

    // MARK: Bonsai

    /// What you said, if it's for Bonsai's job (handing one over, approving,
    /// answering, stopping, asking how it's going): done here and true.
    /// Otherwise false, and it goes to the conversation.
    private func handToBonsai(_ words: String) -> Bool {
        guard let bonsai else { return false }
        bonsai.refresh()
        job.openProject(project: bonsai.planProject)
        let action = job.hear(heard: words, plan: bonsai.plan, running: bonsai.isRunning)
        defer { jobPhase = job.phase() }
        switch action {
        case .passToChat:
            return false
        case .say(let text):
            say(text)
        case .startJob(let request, let project, let text):
            switch bonsai.startVoiceJob(request: request, project: project) {
            case .failure(let failure):
                job.reset()
                say("Bonsai couldn't start: \(failure.message)")
                return true
            case .success(let name):
                job.started(project: name)
                talkWithAppleWhileBonsaiWorks()
                say(text)
                if name != project {
                    let spoken = name.replacingOccurrences(of: "-", with: " ")
                    say("That name was taken, so the project is called \(spoken).")
                }
            }
        case .approve(let text):
            bonsai.continuePlan()
            say(bonsai.error.map { "That didn't work: \($0)" } ?? text)
        case .discard(let text):
            // The job ends when the plan shows it was dropped, so a
            // discard that fails leaves it waiting, as on screen.
            bonsai.discardPlan()
            say(bonsai.error.map { "That didn't work: \($0)" } ?? text)
        case .answer(let answer, let text):
            bonsai.answerPlan(with: answer)
            say(bonsai.error.map { "That didn't work: \($0)" } ?? text)
        case .stop(let text):
            bonsai.stop()
            say(text)
        }
        lastSound = Date()
        return true
    }

    /// Reads out what changed in Bonsai's job since the last tick.
    private func followJob() {
        guard let bonsai else { return }
        if job.phase() != .idle {
            bonsai.refresh()
            job.openProject(project: bonsai.planProject)
            // Only the job's own plan: if the Bonsai screen has moved to
            // another project, the card keeps the job's last plan.
            if let plan = bonsai.plan, job.owns(plan: plan), jobPlan != plan { jobPlan = plan }
            for line in job.observe(plan: bonsai.plan) {
                say(line)
            }
            jobPhase = job.phase()
        } else if let before = choiceBeforeJob, !snapshot.answering, !io.isSpeaking {
            // The job is over and its last words said: back to the model
            // Talk had.
            choiceBeforeJob = nil
            choose(before)
        } else if quietWhileBonsaiWorks, !io.isSpeaking {
            quietWhileBonsaiWorks = false
        }
    }

    /// One Bonsai at a time: while it works, Talk talks with Apple's model.
    /// Where Apple's model can't answer, Talk stays quiet instead: the job
    /// card shows progress, and stop, answers and "how's it going" still
    /// work by voice.
    private func talkWithAppleWhileBonsaiWorks() {
        guard choiceID != Self.appleID else { return }
        guard let apple = choices.first(where: { $0.id == Self.appleID }) else {
            quietWhileBonsaiWorks = true
            return
        }
        let chat = chats[Self.appleID] ?? VoiceChat(model: apple.make())
        chats[Self.appleID] = chat
        _ = chat.refreshModel()
        guard chat.snapshot().model.available else {
            quietWhileBonsaiWorks = true
            say("Apple's model isn't available here, so I'll stay quiet while Bonsai works.")
            return
        }
        choiceBeforeJob = choiceID
        choose(Self.appleID)
        say("I'll talk with Apple's model while Bonsai works.")
    }

    private func say(_ text: String) {
        io.speak(text)
        jobLines.append(text)
        if jobLines.count > 6 { jobLines.removeFirst(jobLines.count - 6) }
        // Every line that may still be queued, so none of them counts as
        // you talking over it (cleared once Talk goes quiet, in tick).
        jobSaid += " " + text
    }

    static let appleID = "apple"

    private static func ms(_ seconds: TimeInterval) -> UInt32 {
        UInt32(max(0, min(seconds * 1000, Double(UInt32.max))))
    }
}

extension VoiceChatError {
    var message: String {
        switch self {
        case .Busy: "The model is still answering. Stop it first."
        case .NothingHeard: "Nothing was heard."
        }
    }
}
