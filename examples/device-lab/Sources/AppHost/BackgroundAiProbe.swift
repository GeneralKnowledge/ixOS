@preconcurrency import AVFoundation
import Foundation
import Observation
import llama

#if canImport(UIKit)
    import UIKit
#endif
#if canImport(FoundationModels)
    import FoundationModels
#endif

/// Background AI probe: which AI still answers when the app is off screen
/// during a listening session the person started (the entity runtime's
/// question, examples/relay/docs/entity-runtime.md, section 5).
///
/// Start it, then lock the phone. It keeps a recording session open (the
/// audio background mode Device Lab already has, with the microphone
/// indicator showing; nothing is kept), and every interval it asks each
/// chosen engine for a short answer: Apple's on-device model, Bonsai on the
/// CPU, Bonsai on Metal, and the laptop's server. Each run is written to a
/// journal *before* it starts, so a run that kills the app (llama.cpp aborts
/// when iOS revokes the GPU) shows as "killed" on the next launch instead of
/// vanishing.
///
/// A research tool, separate from AI Lab: it frees AI Lab's loaded model
/// first and loads its own, small context, one engine at a time.

enum ProbeEngine: String, CaseIterable, Codable, Identifiable, Sendable {
    case apple
    case llamaCPU
    case llamaMetal
    case laptop

    var id: String { rawValue }

    var label: String {
        switch self {
        case .apple: "Apple Intelligence"
        case .llamaCPU: "Bonsai 4B on the CPU"
        case .llamaMetal: "Bonsai 4B on Metal"
        case .laptop: "Laptop server"
        }
    }
}

struct ProbeRecord: Codable, Identifiable, Sendable {
    enum Outcome: String, Codable, Sendable {
        /// Written before the run; still this on the next launch means the
        /// app ended during it.
        case running
        case answered
        case failed
        case killed
        case note
    }

    var id = UUID()
    var engine: ProbeEngine?
    var at = Date()
    var background: Bool
    var outcome: Outcome
    var detail: String
    var tokens = 0
    var seconds = 0.0
    var thermal: String
}

private struct ProbeResult: Sendable {
    var ok: Bool
    var detail: String
    var tokens = 0
    var seconds = 0.0
}

@MainActor
@Observable
final class BackgroundAiProbeModel {
    private(set) var running = false
    private(set) var records: [ProbeRecord] = []
    private(set) var error: String?
    var enabled: Set<ProbeEngine> = [.apple, .llamaCPU, .laptop]
    var laptopAddress: String {
        didSet { UserDefaults.standard.set(laptopAddress, forKey: "probe.laptopAddress") }
    }
    var intervalSeconds = 60

    @ObservationIgnored private let journal = ProbeJournal()
    @ObservationIgnored private let audio = ProbeAudio()
    @ObservationIgnored private var loop: Task<Void, Never>?

    init() {
        laptopAddress = UserDefaults.standard.string(forKey: "probe.laptopAddress") ?? ""
        records = journal.loadMarkingKilled()
        audio.onInterruption = { [weak self] text in
            Task { @MainActor in self?.note(text) }
        }
    }

    func start() {
        guard !running else { return }
        do {
            try audio.start()
        } catch {
            self.error = "Couldn't start listening: \(error.localizedDescription)"
            return
        }
        error = nil
        running = true
        LlamaRuntime.shared.unload()
        note("Started; engines: \(enabled.map(\.label).sorted().joined(separator: ", "))")
        loop = Task { [weak self] in await self?.run() }
    }

    func stop() {
        loop?.cancel()
        loop = nil
        audio.stop()
        running = false
        note("Stopped")
    }

    func clear() {
        records = []
        journal.save([])
    }

    private var isBackground: Bool {
        #if canImport(UIKit)
            UIApplication.shared.applicationState != .active
        #else
            false
        #endif
    }

    private func note(_ text: String) {
        let record = ProbeRecord(
            engine: nil, background: isBackground, outcome: .note, detail: text,
            thermal: ProbeJournal.thermal())
        records.insert(record, at: 0)
        journal.save(records)
    }

    private func run() async {
        while !Task.isCancelled {
            for engine in ProbeEngine.allCases where enabled.contains(engine) {
                if Task.isCancelled { return }
                var record = ProbeRecord(
                    engine: engine, background: isBackground, outcome: .running,
                    detail: "", thermal: ProbeJournal.thermal())
                records.insert(record, at: 0)
                journal.save(records)  // on disk before the run can crash the app
                let address = laptopAddress
                let result = await ProbeRunner.run(engine, laptop: address)
                record.outcome = result.ok ? .answered : .failed
                record.detail = result.detail
                record.tokens = result.tokens
                record.seconds = result.seconds
                record.thermal = ProbeJournal.thermal()
                if let index = records.firstIndex(where: { $0.id == record.id }) {
                    records[index] = record
                }
                journal.save(records)
            }
            try? await Task.sleep(for: .seconds(intervalSeconds))
        }
    }
}

/// The records in Application Support/BackgroundProbe/journal.json.
private final class ProbeJournal: Sendable {
    private var url: URL? {
        guard
            let base = try? FileManager.default.url(
                for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil,
                create: true)
        else { return nil }
        let folder = base.appendingPathComponent("BackgroundProbe", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder.appendingPathComponent("journal.json")
    }

    func loadMarkingKilled() -> [ProbeRecord] {
        guard let url, let data = try? Data(contentsOf: url),
            var records = try? JSONDecoder().decode([ProbeRecord].self, from: data)
        else { return [] }
        var changed = false
        for index in records.indices where records[index].outcome == .running {
            records[index].outcome = .killed
            records[index].detail = "The app ended during this run (crash or iOS stopped it)."
            changed = true
        }
        if changed { save(records) }
        return records
    }

    func save(_ records: [ProbeRecord]) {
        guard let url, let data = try? JSONEncoder().encode(Array(records.prefix(500))) else { return }
        try? data.write(to: url, options: .atomic)
    }

    static func thermal() -> String {
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: "nominal"
        case .fair: "fair"
        case .serious: "serious"
        case .critical: "critical"
        @unknown default: "unknown"
        }
    }
}

/// A recording session that keeps the app running off screen. The audio is
/// read and dropped.
private final class ProbeAudio: @unchecked Sendable {
    private let engine = AVAudioEngine()
    private var observer: NSObjectProtocol?
    var onInterruption: (@Sendable (String) -> Void)?

    func start() throws {
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker])
        try session.setActive(true)
        let input = engine.inputNode
        input.installTap(onBus: 0, bufferSize: 4096, format: input.outputFormat(forBus: 0)) { _, _ in }
        try engine.start()
        let report = onInterruption
        observer = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification, object: session, queue: nil
        ) { note in
            let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            let began = raw.flatMap(AVAudioSession.InterruptionType.init(rawValue:)) == .began
            report?(began ? "Audio interrupted (a call, Siri or another app)" : "Audio interruption ended")
        }
    }

    func stop() {
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
}

private enum ProbeRunner {
    static let prompt = "In one sentence, why is the sky blue?"
    static let maxTokens = 32  // swift-only: the probe's own answer length

    static func run(_ engine: ProbeEngine, laptop: String) async -> ProbeResult {
        let started = Date()
        var result: ProbeResult
        switch engine {
        case .apple: result = await apple()
        case .llamaCPU: result = await llama(gpu: false)
        case .llamaMetal: result = await llama(gpu: true)
        case .laptop: result = await server(laptop)
        }
        result.seconds = Date().timeIntervalSince(started)
        return result
    }

    static func apple() async -> ProbeResult {
        #if canImport(FoundationModels)
            if #available(iOS 26.0, *) {
                guard case .available = SystemLanguageModel.default.availability else {
                    return ProbeResult(ok: false, detail: "Apple Intelligence is not available on this phone now.")
                }
                do {
                    let session = LanguageModelSession()
                    let response = try await session.respond(to: prompt)
                    let text = response.content
                    return ProbeResult(
                        ok: true, detail: String(text.prefix(120)),
                        tokens: text.split(separator: " ").count)
                } catch {
                    return ProbeResult(ok: false, detail: "\(error)")
                }
            }
        #endif
        return ProbeResult(ok: false, detail: "Needs iOS 26.")
    }

    static func llama(gpu: Bool) async -> ProbeResult {
        guard let path = LlamaModelFile.bonsai4B.localURL?.path, LlamaModelFile.bonsai4B.isDownloaded
        else {
            return ProbeResult(ok: false, detail: "Download Bonsai 4B in AI Lab first.")
        }
        return await Task.detached(priority: .userInitiated) {
            ProbeLlama.generate(path: path, prompt: prompt, maxTokens: maxTokens, gpu: gpu)
        }.value
    }

    /// The laptop's OpenAI-style server (`bonsai_serve` or `llama-server`):
    /// `100.x.y.z:8642` or a full `http://` address.
    static func server(_ address: String) async -> ProbeResult {
        let trimmed = address.trimmingCharacters(in: .whitespaces)
        guard !trimmed.isEmpty else { return ProbeResult(ok: false, detail: "No laptop address set.") }
        let base = trimmed.hasPrefix("http") ? trimmed : "http://\(trimmed)"
        guard let url = URL(string: base + "/v1/chat/completions") else {
            return ProbeResult(ok: false, detail: "Not an address: \(trimmed)")
        }
        var request = URLRequest(url: url, timeoutInterval: 60)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let body: [String: Any] = [
            "model": "default", "max_tokens": maxTokens, "temperature": 0,
            "messages": [["role": "user", "content": prompt]],
        ]
        request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        do {
            let (data, response) = try await URLSession.shared.data(for: request)
            let status = (response as? HTTPURLResponse)?.statusCode ?? 0
            guard status == 200,
                let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            else { return ProbeResult(ok: false, detail: "HTTP \(status)") }
            let choices = json["choices"] as? [[String: Any]]
            let message = choices?.first?["message"] as? [String: Any]
            let text = message?["content"] as? String ?? ""
            let usage = json["usage"] as? [String: Any]
            return ProbeResult(
                ok: true, detail: String(text.prefix(120)),
                tokens: usage?["completion_tokens"] as? Int ?? 0)
        } catch {
            return ProbeResult(ok: false, detail: error.localizedDescription)
        }
    }
}

/// One short greedy answer from a freshly loaded model, freed afterwards.
/// `gpu: false` keeps every layer, the KV cache and every op on the CPU.
private enum ProbeLlama {
    static func generate(path: String, prompt: String, maxTokens: Int, gpu: Bool) -> ProbeResult {
        llama_backend_init()
        var modelParams = llama_model_default_params()
        modelParams.n_gpu_layers = gpu ? 999 : 0
        guard let model = llama_model_load_from_file(path, modelParams) else {
            return ProbeResult(ok: false, detail: "Couldn't load the model.")
        }
        defer { llama_model_free(model) }
        var contextParams = llama_context_default_params()
        contextParams.n_ctx = 512
        contextParams.n_batch = 512
        contextParams.offload_kqv = gpu
        contextParams.op_offload = gpu
        let cores = Int32(max(1, ProcessInfo.processInfo.activeProcessorCount - 2))
        contextParams.n_threads = cores
        contextParams.n_threads_batch = cores
        guard let context = llama_init_from_model(model, contextParams) else {
            return ProbeResult(ok: false, detail: "Couldn't create a context.")
        }
        defer { llama_free(context) }
        guard let vocab = llama_model_get_vocab(model) else {
            return ProbeResult(ok: false, detail: "No vocabulary.")
        }
        let length = Int32(prompt.utf8.count)
        var tokens = [llama_token](repeating: 0, count: Int(length) + 16)
        let count = llama_tokenize(vocab, prompt, length, &tokens, Int32(tokens.count), true, true)
        guard count > 0 else { return ProbeResult(ok: false, detail: "Couldn't tokenize.") }
        tokens = Array(tokens.prefix(Int(count)))
        let status = tokens.withUnsafeMutableBufferPointer { buffer in
            llama_decode(context, llama_batch_get_one(buffer.baseAddress, Int32(buffer.count)))
        }
        guard status == 0 else { return ProbeResult(ok: false, detail: "Prompt decode failed (\(status)).") }
        let sampler = llama_sampler_chain_init(llama_sampler_chain_default_params())
        defer { llama_sampler_free(sampler) }
        llama_sampler_chain_add(sampler, llama_sampler_init_greedy())
        var bytes: [UInt8] = []
        var produced = 0
        for _ in 0..<maxTokens {
            var token = llama_sampler_sample(sampler, context, -1)
            if llama_vocab_is_eog(vocab, token) { break }
            produced += 1
            var piece = [CChar](repeating: 0, count: 64)
            let n = llama_token_to_piece(vocab, token, &piece, Int32(piece.count), 0, false)
            if n > 0 { bytes += piece.prefix(Int(n)).map { UInt8(bitPattern: $0) } }
            let next = withUnsafeMutablePointer(to: &token) { pointer in
                llama_decode(context, llama_batch_get_one(pointer, 1))
            }
            guard next == 0 else {
                return ProbeResult(ok: false, detail: "Decode failed after \(produced) tokens (\(next)).", tokens: produced)
            }
        }
        let text = String(decoding: bytes, as: UTF8.self)
        return ProbeResult(ok: true, detail: String(text.prefix(120)), tokens: produced)
    }
}
