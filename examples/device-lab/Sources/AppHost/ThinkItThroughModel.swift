@preconcurrency import ForgeFFI
import Foundation
import Observation

/// The Think It Through screen's view of Rust's `BonsaiReasoner`
/// (rust/src/reasoner): Rust runs the steps, checks answers in Python and
/// decides how sure the answer is; this copies the snapshot for the view,
/// passes taps on, and hands each new step's sentence to `say` so the
/// phone can speak what it's doing.
@MainActor
@Observable
public final class ThinkItThroughModel {
    public private(set) var snapshot: ReasonerSnapshot?
    public private(set) var samples: [ReasonerSample] = []
    public private(set) var error: String?
    /// The person's question.
    public var question = ""
    /// A `LlamaModelFile` id, or `scriptedID`.
    public var modelID: String = LlamaModelFile.catalogue[0].id
    public static let scriptedID = "scripted"
    public var isScripted: Bool { modelID == Self.scriptedID }

    @ObservationIgnored let reasoner: BonsaiReasoner
    /// Speaks a sentence (Narrator); nil in tests.
    @ObservationIgnored private let say: (@MainActor (String) -> Void)?
    @ObservationIgnored private let quiet: (@MainActor () -> Void)?
    @ObservationIgnored private var models: [String: LlamaCppModel] = [:]
    /// The steps already spoken, by index, and whether the result was.
    @ObservationIgnored private var spoken = Set<UInt32>()
    @ObservationIgnored private var spokeResult = false

    public init(
        reasoner: BonsaiReasoner, say: (@MainActor (String) -> Void)? = nil,
        quiet: (@MainActor () -> Void)? = nil
    ) {
        self.reasoner = reasoner
        self.say = say
        self.quiet = quiet
        samples = reasoner.samples()
        snapshot = reasoner.snapshot()
    }

    public var isRunning: Bool { snapshot?.running ?? false }
    public var settings: ReasonerSettings { snapshot?.settings ?? reasoner.settings() }

    var downloadedModels: [LlamaModelFile] {
        LlamaModelFile.catalogue.filter(\.isDownloaded)
    }

    /// Copies Rust's snapshot (ten times a second while the model writes)
    /// until the calling task is cancelled (attach with `.task`).
    public func follow() async {
        if !isScripted, !downloadedModels.contains(where: { $0.id == modelID }) {
            modelID = downloadedModels.first?.id ?? Self.scriptedID
        }
        while !Task.isCancelled {
            refresh()
            try? await Task.sleep(for: .milliseconds(isRunning ? 100 : 400))
        }
        // The screen closed: stop talking, but let the run finish.
        quiet?()
    }

    public func refresh() {
        let next = reasoner.snapshot()
        if next != snapshot { snapshot = next }
        narrate(next)
    }

    /// Says each step as it starts, and the answer when the run ends.
    private func narrate(_ snapshot: ReasonerSnapshot) {
        guard snapshot.settings.narrate, let say else { return }
        for step in snapshot.steps where !spoken.contains(step.index) {
            spoken.insert(step.index)
            // A step that ended before it was seen is said as it ended.
            say(step.title)
        }
        if !snapshot.running, !spokeResult, let result = snapshot.result {
            spokeResult = true
            switch result.outcome {
            case .stopped: say("Stopped.")
            case .failed: say("It failed.")
            default:
                let short = result.answer.count <= 120
                say(short ? "The answer is \(result.answer). \(result.explanation)" : "Done. \(result.explanation)")
            }
        }
    }

    public func update(_ change: (inout ReasonerSettings) -> Void) {
        var next = settings
        change(&next)
        do {
            try reasoner.setSettings(settings: next)
            error = nil
        } catch {
            self.error = Self.message(error)
        }
        refresh()
    }

    public func ask() {
        start { reasoner, model in try reasoner.start(model: model, question: question) }
    }

    public func run(sample: ReasonerSample) {
        question = sample.question
        if isScripted {
            begin { try reasoner.startScripted(id: sample.id) }
            return
        }
        start { reasoner, model in try reasoner.startSample(model: model, id: sample.id) }
    }

    public func stop() {
        reasoner.stop()
        quiet?()
        refresh()
    }

    public func transcript() -> String { reasoner.transcript() }

    private func start(_ go: (BonsaiReasoner, LlamaCppModel) throws -> Void) {
        guard !isScripted else {
            error = "Scripted answers only the samples. Pick a sample, or choose a Bonsai model."
            return
        }
        guard let file = LlamaModelFile.catalogue.first(where: { $0.id == modelID }), file.isDownloaded
        else {
            error = "Download a Bonsai model first (Tools, Bonsai on iPhone)."
            return
        }
        let model = models[file.id] ?? LlamaCppModel(file: file)
        models[file.id] = model
        begin { try go(reasoner, model) }
    }

    private func begin(_ go: () throws -> Void) {
        quiet?()
        spoken = []
        spokeResult = false
        // The clock and sun tools give the phone's local time.
        let zone = TimeZone.current
        reasoner.setTimeZone(
            utcOffsetMinutes: Int32(zone.secondsFromGMT() / 60), name: zone.identifier)
        do {
            try go()
            error = nil
        } catch {
            self.error = Self.message(error)
        }
        refresh()
    }

    static func message(_ error: Error) -> String {
        if let failure = error as? ReasonerError {
            switch failure {
            case .Busy: return "It is still working on a question. Stop it first."
            case .EmptyQuestion: return "Write a question first."
            case .UnknownSample(let id): return "There is no sample called \(id)."
            case .Settings(let reason): return "The settings couldn't be saved: \(reason)"
            }
        }
        return "\(error)"
    }
}

extension ThinkItThroughModel {
    /// Settings and checks under Application Support; Python checks the
    /// answers when this build has it.
    static func live(python: PythonHost?) -> ThinkItThroughModel {
        let folder = URL.applicationSupportDirectory
            .appendingPathComponent("Think It Through", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return ThinkItThroughModel(
            reasoner: BonsaiReasoner(python: python, folder: folder.path),
            say: { Narrator.shared.say($0) },
            quiet: { Narrator.shared.quiet() })
    }
}
