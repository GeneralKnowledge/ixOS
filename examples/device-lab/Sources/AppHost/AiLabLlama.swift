@preconcurrency import ForgeFFI
import Foundation
import llama

#if canImport(os)
    import os
#endif

/// GGUF models on the phone through llama.cpp's prebuilt XCFramework (Metal
/// kernels embedded, so nothing compiles on Linux). Built for PrismML's
/// Ternary-Bonsai-2 models in Q2_0, the 1060 lab's low-bit finding: the 4B
/// scored 44/50 on GSM8K against Qwen3.5-4B's 46 at a third of the size.
///
/// An experiment in Device Lab's AI Lab, not a framework service yet
/// (docs/local-ai.md names llama.cpp as the second engine; it moves into
/// forge-services only once it has proven itself on the phone).

/// A model AI Lab can download and run.
struct LlamaModelFile: Identifiable, Hashable, Sendable {
    let id: String
    let name: String
    let fileName: String
    /// Hugging Face download, pinned to a revision.
    let url: URL
    /// Approximate size, for the free-space check and the progress bar.
    let bytes: Int64
    let note: String

    static let bonsai4B = LlamaModelFile(
        id: "bonsai-2-4b-q2_0",
        name: "Ternary-Bonsai-2 4B",
        fileName: "Ternary-Bonsai-2-4B-Q2_0.gguf",
        url: URL(
            string:
                "https://huggingface.co/prism-ml/Ternary-Bonsai-2-4B-gguf/resolve/50ebba61be85e5be07e8083db468ace0fc1bac43/Ternary-Bonsai-2-4B-Q2_0.gguf"
        )!,
        bytes: 1_210_000_000,
        note: "1.2 GB. Close to Qwen3.5 4B on maths in the 1060 lab.")

    static let bonsai9B = LlamaModelFile(
        id: "bonsai-2-9b-q2_0",
        name: "Ternary-Bonsai-2 9B",
        fileName: "Ternary-Bonsai-2-9B-Q2_0.gguf",
        url: URL(
            string:
                "https://huggingface.co/prism-ml/Ternary-Bonsai-2-9B-gguf/resolve/main/Ternary-Bonsai-2-9B-Q2_0.gguf"
        )!,
        bytes: 2_560_000_000,
        note: "2.6 GB. A memory test: it may not fit in what iOS gives the app.")

    static let catalogue: [LlamaModelFile] = [.bonsai4B, .bonsai9B]

    /// The 9B with its MTP predictor layer added (the 1060 lab's
    /// experiments/ixos-mtp/graft_mtp.py: the Q2_0 file above plus PrismML's
    /// Q8_0 MTP layer), served by the laptop's file server at `host`
    /// (`python3 -m http.server 8000` in ~/1060/models). PrismML publishes
    /// the MTP layer only in its own PQ2_0 format, which this llama.cpp
    /// can't read.
    static func bonsai9BMTP(host: String) -> LlamaModelFile? {
        guard !host.isEmpty, let url = URL(string: "http://\(host):8000/Ternary-Bonsai-2-9B-Q2_0-MTP.gguf")
        else { return nil }
        return LlamaModelFile(
            id: "bonsai-2-9b-q2_0-mtp",
            name: "Ternary-Bonsai-2 9B with MTP",
            fileName: "Ternary-Bonsai-2-9B-Q2_0-MTP.gguf",
            url: url,
            bytes: 2_830_000_000,
            note: "2.8 GB, from the laptop (\(host):8000). The 9B plus its predictor layer, for MTP drafting below.")
    }

    /// Application Support/Models/llama, kept out of iCloud backups.
    static var folder: URL {
        get throws {
            let base = try FileManager.default.url(
                for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil,
                create: true)
            var folder = base.appendingPathComponent("Models/llama", isDirectory: true)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try folder.setResourceValues(values)
            return folder
        }
    }

    var localURL: URL? { try? Self.folder.appendingPathComponent(fileName) }

    var isDownloaded: Bool {
        guard let path = localURL?.path else { return false }
        return FileManager.default.fileExists(atPath: path)
    }
}

/// AI Lab's model interface over one GGUF file. Rust calls `generate` from
/// its own thread, one request at a time; the weights load on the first
/// answer and stay loaded (one model at a time, see `LlamaRuntime`).
final class LlamaCppModel: AiModel, @unchecked Sendable {
    static let contextTokens: UInt32 = 4096

    let file: LlamaModelFile

    init(file: LlamaModelFile) {
        self.file = file
    }

    func describe() -> AiModelInfo {
        let ready = file.isDownloaded
        // Runs with and without drafting are told apart in AI Lab's records.
        let drafts = LlamaRuntime.shared.draftsSetting
        let cache = LlamaRuntime.shared.kvCacheSetting
        return AiModelInfo(
            id: (drafts > 0 ? "\(file.id)+mtp\(drafts)" : file.id) + cache.idSuffix,
            name: "\(file.name) (llama.cpp\(drafts > 0 ? ", MTP \(drafts)" : "")\(cache.nameSuffix))", available: ready,
            unavailableReason: ready ? nil : "Download the model first.",
            contextTokens: Self.contextTokens)
    }

    func generate(request: AiRequest, sink: TextSink) async throws {
        guard let path = file.localURL?.path, file.isDownloaded else {
            throw AiModelError.Unavailable(reason: "Download the model first.")
        }
        try LlamaRuntime.shared.generate(
            path: path, prompt: Self.chatML(request.messages), maxTokens: Int(request.maxTokens),
            temperature: Float(request.temperature), grammar: nil, sink: sink)
    }

    /// Qwen3.5's chat format (Bonsai is built on Qwen3.5), with thinking
    /// turned off the way Qwen's own template does it, as the 1060 lab ran
    /// it ("greedy, thinking off").
    static func chatML(_ messages: [AiMessage], answerPrefix: String? = nil) -> String {
        var text = ""
        for message in messages where !message.content.isEmpty {
            let role: String
            switch message.role {
            case .system: role = "system"
            case .user: role = "user"
            case .assistant: role = "assistant"
            }
            // Earlier answers keep the empty thinking block the answer was
            // written after, so each prompt continues the one before it and
            // llama.cpp's saved state can be reused (LlamaRuntime).
            let thinking = message.role == .assistant ? Self.noThinking : ""
            text += "<|im_start|>\(role)\n\(thinking)\(message.content)<|im_end|>\n"
        }
        // Think It Through can let the model think (`<think>\n`) or hand
        // it the thinking it did before (a closed block with text in it).
        return text + "<|im_start|>assistant\n" + (answerPrefix ?? noThinking)
    }

    static let noThinking = "<think>\n\n</think>\n\n"
}

/// Bonsai Harness drives the same model with a grammar: every answer must
/// be one tool call of the shapes Rust allows (rust/src/harness/calls.rs).
extension LlamaCppModel: HarnessModel {
    func generate(request: AiRequest, grammar: String?, sink: TextSink) async throws {
        guard let path = file.localURL?.path, file.isDownloaded else {
            throw AiModelError.Unavailable(reason: "Download the model first.")
        }
        try LlamaRuntime.shared.generate(
            path: path, prompt: Self.chatML(request.messages), maxTokens: Int(request.maxTokens),
            temperature: Float(request.temperature), grammar: grammar, sink: sink)
    }
}

/// Think It Through (rust/src/reasoner) drives the same model with a
/// grammar and, when thinking is on, with what its turn starts with.
extension LlamaCppModel: ReasonerModel {
    func generate(
        request: AiRequest, grammar: String?, answerPrefix: String?, sink: TextSink
    ) async throws {
        guard let path = file.localURL?.path, file.isDownloaded else {
            throw AiModelError.Unavailable(reason: "Download the model first.")
        }
        try LlamaRuntime.shared.generate(
            path: path, prompt: Self.chatML(request.messages, answerPrefix: answerPrefix),
            maxTokens: Int(request.maxTokens), temperature: Float(request.temperature),
            grammar: grammar, sink: sink)
    }
}

/// The one loaded model and its context. A lock serialises loading and
/// answering; loading another file frees the previous one first, so two
/// models are never in memory together.
final class LlamaRuntime: @unchecked Sendable {
    static let shared = LlamaRuntime()

    private let lock = NSLock()
    private var path: String?
    private var model: OpaquePointer?
    private var context: OpaquePointer?
    /// The tokens whose keys and values are in the context now, in order.
    /// A prompt that starts with them reads only the rest: a harness turn
    /// repeats the instructions and the history before it, so only the
    /// newest step is new (each turn used to re-read the whole prompt).
    private var cached: [llama_token] = []
    /// The context saved just after the last grammar prompt was read, with
    /// that prompt's tokens. Bonsai is built on Qwen3.5, whose linear
    /// attention layers keep a running state that can't be cut back to an
    /// earlier position, so the live cache can only be reused when a new
    /// prompt continues it exactly. A harness turn continues the previous
    /// turn's prompt (that prompt, the answer, the result), so restoring
    /// this saved state reads only the newest step.
    private var checkpoint: (tokens: [llama_token], state: [UInt8], mtp: (state: [UInt8], pending: [Float])?)?
    /// MTP drafting (LlamaMtp.swift), when it is switched on and the model
    /// file has the predictor layer.
    private var mtp: LlamaMtp?
    /// What the loaded model was loaded with (drafts per pass); a different
    /// setting reloads it at the next answer.
    private var loadedDrafts = 0
    private var loadedCache = LlamaKvCache.f16
    /// The drafts setting and the last drafting figures, behind their own
    /// lock: `lock` is held for a whole answer, and the screen reads these
    /// every two seconds.
    private let settingsLock = NSLock()
    private var requestedDrafts = 0
    private var requestedCache = LlamaKvCache.f16
    private var publishedStats: (drafts: Int, drafted: Int, accepted: Int)?
    /// How many of the last prompt's tokens came from the cache.
    private(set) var lastReusedTokens = 0
    /// How long the last load took, for the screen.
    private(set) var lastLoadSeconds: Double?

    private static let batchSize = 512

    private init() {
        llama_backend_init()
    }

    /// The UserDefaults key of the drafts setting (0, 1 or 2).
    static let mtpDraftsKey = "llamaLab.mtpDrafts"

    /// Drafts per pass for the next answer: 0 switches MTP off. A change
    /// reloads the model at the next answer.
    func setMtpDrafts(_ drafts: Int) {
        settingsLock.lock()
        defer { settingsLock.unlock() }
        requestedDrafts = max(0, min(2, drafts))
    }

    /// The UserDefaults key of the K/V cache setting (`LlamaKvCache` raw value).
    static let kvCacheKey = "llamaLab.kvCache"

    /// The K/V cache format for the next answer. A change reloads the model
    /// at the next answer.
    func setKvCache(_ cache: LlamaKvCache) {
        settingsLock.lock()
        defer { settingsLock.unlock() }
        requestedCache = cache
    }

    /// The K/V cache format asked for.
    var kvCacheSetting: LlamaKvCache {
        settingsLock.lock()
        defer { settingsLock.unlock() }
        return requestedCache
    }

    /// Drafts per pass asked for (0 = off).
    var draftsSetting: Int {
        settingsLock.lock()
        defer { settingsLock.unlock() }
        return requestedDrafts
    }

    /// What drafting did since the model loaded, as of the last answer: nil
    /// when it isn't on (switched off, or the file has no MTP layer).
    func mtpStats() -> (drafts: Int, drafted: Int, accepted: Int)? {
        settingsLock.lock()
        defer { settingsLock.unlock() }
        return publishedStats
    }

    private func publishStatsLocked() {
        let stats = mtp.map { (drafts: $0.drafts, drafted: $0.drafted, accepted: $0.accepted) }
        settingsLock.lock()
        publishedStats = stats
        settingsLock.unlock()
    }

    /// Frees the model if `path` (or any model, with nil) is loaded.
    func unload(path: String? = nil) {
        lock.lock()
        defer { lock.unlock() }
        if path == nil || path == self.path { freeLocked() }
    }

    /// With a `grammar` (GBNF), the answer is greedy and follows it.
    func generate(
        path: String, prompt: String, maxTokens: Int, temperature: Float, grammar: String?,
        sink: TextSink
    ) throws {
        lock.lock()
        defer { lock.unlock() }
        let (model, context) = try loadLocked(path)
        guard let vocab = llama_model_get_vocab(model) else {
            throw AiModelError.Engine(reason: "The model has no vocabulary.")
        }

        var tokens = try Self.tokenize(prompt, vocab: vocab)
        guard !tokens.isEmpty else {
            throw AiModelError.Engine(reason: "The prompt is empty.")
        }
        let window = Int(llama_n_ctx(context))
        guard tokens.count + maxTokens <= window else {
            throw AiModelError.ContextTooLong(
                reason: "\(tokens.count) prompt tokens + \(maxTokens) answer tokens is over \(window).")
        }

        // Keep the part of the context this prompt starts with and read
        // only the rest. The answer is the same as reading it all again
        // (the same tokens at the same positions); at least one token is
        // always read, for the logits of the first answer token.
        let memory = llama_get_memory(context)
        var start = min(Self.commonPrefix(cached, tokens), tokens.count - 1)
        let saved = checkpoint.map { $0.tokens.count < tokens.count && tokens.starts(with: $0.tokens) } ?? false
        // With drafting, the draft cache needs the target's state at the
        // position before the first new token, which is only kept for the
        // end of the cache: reuse only a prompt that continues it whole.
        let mtpReuse = mtp == nil || start == cached.count
        if start > 0, mtpReuse, start >= (saved ? checkpoint!.tokens.count : 0),
            llama_memory_seq_rm(memory, 0, llama_pos(start), -1)
        {
            // Plain attention: cut the live cache back to the shared start.
            if let mtp { _ = llama_memory_seq_rm(llama_get_memory(mtp.context), 0, llama_pos(start), -1) }
        } else if saved, let checkpoint, restoreLocked(context, checkpoint.state),
            restoreDraftLocked(checkpoint.mtp)
        {
            start = checkpoint.tokens.count
        } else {
            llama_memory_clear(memory, true)
            mtp?.clear()
            start = 0
        }
        cached = Array(tokens[0..<start])
        lastReusedTokens = start

        // Read the prompt in batches, checking for Stop between them.
        while start < tokens.count {
            if sink.isStopped() || Task.isCancelled { return }
            let end = min(start + Self.batchSize, tokens.count)
            let status = decodeLocked(context, tokens[start..<end], at: start, logits: .last)
            guard status == 0 else {
                forgetCacheLocked(context)
                throw AiModelError.Engine(reason: "llama.cpp failed reading the prompt (\(status)).")
            }
            cached += tokens[start..<end]
            start = end
        }
        // Harness turns (the ones with a grammar) continue each other: save
        // the state at the end of this prompt for the next turn.
        if grammar != nil { saveCheckpointLocked(context, tokens: tokens) }
        tokens.removeAll()

        let sampler = Self.sampler(temperature: temperature)
        defer { llama_sampler_free(sampler) }
        var constraint: UnsafeMutablePointer<llama_sampler>?
        if let grammar {
            guard let parsed = llama_sampler_init_grammar(vocab, grammar, "root") else {
                throw AiModelError.Engine(reason: "llama.cpp could not read the answer's grammar.")
            }
            constraint = parsed
        }
        defer { if let constraint { llama_sampler_free(constraint) } }

        if grammar == nil, let mtp {
            try answerWithDrafts(
                context: context, vocab: vocab, mtp: mtp, sampler: sampler, maxTokens: maxTokens, sink: sink)
            return
        }

        // One push per token, so AI Lab's pieces per second is tokens per
        // second. Bytes wait until they form whole UTF-8 characters.
        var pending: [UInt8] = []
        for _ in 0..<maxTokens {
            let token =
                if let constraint {
                    Self.constrainedGreedy(context: context, vocab: vocab, grammar: constraint)
                } else {
                    llama_sampler_sample(sampler, context, -1)
                }
            if llama_vocab_is_eog(vocab, token) { break }
            pending += Self.piece(token, vocab: vocab)
            if let text = String(bytes: pending, encoding: .utf8) {
                pending.removeAll()
                if !text.isEmpty, !sink.push(text: text) { return }
            } else if pending.count > 16 {
                let text = String(decoding: pending, as: UTF8.self)
                pending.removeAll()
                if !sink.push(text: text) { return }
            }
            if Task.isCancelled { return }
            let status = decodeLocked(context, [token][...], at: cached.count, logits: .last)
            guard status == 0 else {
                forgetCacheLocked(context)
                throw AiModelError.Engine(reason: "llama.cpp failed while answering (\(status)).")
            }
            cached.append(token)
        }
        if !pending.isEmpty {
            _ = sink.push(text: String(decoding: pending, as: UTF8.self))
        }
    }

    // MARK: Reading tokens

    enum Logits { case last, all }

    /// The target reads `tokens` at positions `start...`, with logits for the
    /// last token or all of them; with drafting on, the draft context then
    /// reads them too, so its cache always follows the target's.
    private func decodeLocked(
        _ context: OpaquePointer, _ tokens: ArraySlice<llama_token>, at start: Int, logits: Logits
    ) -> Int32 {
        guard let batch = llama_batch_ext_init(context) else { return -1 }
        defer { llama_batch_ext_free(batch) }
        for (k, token) in tokens.enumerated() {
            let index = llama_batch_ext_add_token(batch, 0, token)
            guard index >= 0 else { return -1 }
            var position = llama_pos(start + k)
            _ = llama_batch_ext_set_pos(batch, index, &position)
            _ = llama_batch_ext_set_output_logits(batch, index, logits == .all || k == tokens.count - 1)
        }
        let status = llama_process(context, LLAMA_PROCESS_TYPE_DECODE, batch)
        guard status == 0 else { return status }
        if let mtp, !mtp.catchUp(target: context, tokens: tokens, start: start) {
            // The draft cache no longer follows: answer without drafts.
            self.mtp = nil
        }
        return 0
    }

    /// The answer with MTP drafts: each pass the target reads the token it
    /// chose plus the draft layer's guesses, keeps the guesses it would have
    /// chosen itself (sampled the same way, so the text is unchanged) and
    /// one token of its own, and drops the rest from both caches.
    private func answerWithDrafts(
        context: OpaquePointer, vocab: OpaquePointer, mtp: LlamaMtp,
        sampler: UnsafeMutablePointer<llama_sampler>, maxTokens: Int, sink: TextSink
    ) throws {
        let vocabSize = Int(llama_vocab_n_tokens(vocab))
        var pending: [UInt8] = []
        var produced = 0
        /// Pushes a token's text; false when the answer must end.
        func emit(_ token: llama_token) -> Bool {
            produced += 1
            pending += Self.piece(token, vocab: vocab)
            if let text = String(bytes: pending, encoding: .utf8) {
                pending.removeAll()
                if !text.isEmpty, !sink.push(text: text) { return false }
            } else if pending.count > 16 {
                let text = String(decoding: pending, as: UTF8.self)
                pending.removeAll()
                if !sink.push(text: text) { return false }
            }
            return true
        }
        defer {
            if !pending.isEmpty { _ = sink.push(text: String(decoding: pending, as: UTF8.self)) }
            publishStatsLocked()
        }

        var next = llama_sampler_sample(sampler, context, -1)
        while produced < maxTokens {
            if llama_vocab_is_eog(vocab, next) { return }
            if !emit(next) || Task.isCancelled || sink.isStopped() { return }
            let position = cached.count
            let room = min(mtp.drafts, maxTokens - produced, Int(llama_n_ctx(context)) - position - 2)
            let guesses = room > 0 ? Array(mtp.draft(after: next, at: position, vocab: vocabSize).prefix(room)) : []
            let pass = [next] + guesses
            let status = decodeLocked(context, pass[...], at: position, logits: .all)
            guard status == 0 else {
                forgetCacheLocked(context)
                throw AiModelError.Engine(reason: "llama.cpp failed while answering (\(status)).")
            }
            // The target's own choice after each token of the pass; a guess
            // counts only while it matches.
            var kept = 0
            var choice = llama_sampler_sample(sampler, context, 0)
            while kept < guesses.count, choice == guesses[kept] {
                kept += 1
                choice = llama_sampler_sample(sampler, context, Int32(kept))
            }
            cached += pass[0...kept]
            if kept < guesses.count {
                _ = llama_memory_seq_rm(llama_get_memory(context), 0, llama_pos(position + 1 + kept), -1)
            }
            if self.mtp != nil { mtp.accept(kept, guessed: guesses.count, firstPosition: position) }
            for index in 0..<kept {
                if produced >= maxTokens { return }
                if llama_vocab_is_eog(vocab, guesses[index]) { return }
                if !emit(guesses[index]) { return }
            }
            next = choice
            if self.mtp == nil {
                // Drafting broke off: finish one token at a time.
                while produced < maxTokens {
                    if llama_vocab_is_eog(vocab, next) || !emit(next) || Task.isCancelled { return }
                    let status = decodeLocked(context, [next][...], at: cached.count, logits: .last)
                    guard status == 0 else {
                        forgetCacheLocked(context)
                        throw AiModelError.Engine(reason: "llama.cpp failed while answering (\(status)).")
                    }
                    cached.append(next)
                    next = llama_sampler_sample(sampler, context, -1)
                }
                return
            }
        }
    }

    // MARK: Loading

    private func loadLocked(_ path: String) throws -> (OpaquePointer, OpaquePointer) {
        let drafts = draftsSetting
        let cache = kvCacheSetting
        if path == self.path, drafts == loadedDrafts, cache == loadedCache, let model, let context { return (model, context) }
        freeLocked()

        // The file is memory-mapped; refuse early rather than be killed by
        // iOS when it clearly can't fit.
        let size = (try? FileManager.default.attributesOfItem(atPath: path)[.size] as? Int64) ?? 0
        if let available = Self.availableMemory(), size > 0, available < UInt64(size) + 300_000_000 {
            throw AiModelError.Unavailable(
                reason:
                    "Not enough memory: the model needs about \(size / 1_000_000) MB and iOS gives this app \(available / 1_000_000) MB now."
            )
        }

        let started = Date()
        var modelParams = llama_model_default_params()
        modelParams.n_gpu_layers = 999  // everything on the GPU (Metal)
        // The predictor layer (~0.26 GB for the 9B) loads only for drafting.
        modelParams.load_mtp = drafts > 0
        guard let model = llama_model_load_from_file(path, modelParams) else {
            throw AiModelError.Engine(reason: "llama.cpp could not load the model file.")
        }
        var contextParams = llama_context_default_params()
        contextParams.n_ctx = LlamaCppModel.contextTokens
        contextParams.n_batch = UInt32(Self.batchSize)
        let cores = Int32(max(1, ProcessInfo.processInfo.activeProcessorCount - 2))
        contextParams.n_threads = cores
        contextParams.n_threads_batch = cores
        // Drafting checks up to `drafts` guesses a pass and drops the
        // rejected ones; Qwen3.5's linear-attention state can only go back
        // that far with a snapshot per position.
        contextParams.n_rs_seq = UInt32(drafts)
        cache.apply(to: &contextParams)
        guard let context = llama_init_from_model(model, contextParams) else {
            llama_model_free(model)
            throw AiModelError.Engine(reason: "llama.cpp could not create a context (memory?).")
        }
        self.path = path
        self.model = model
        self.context = context
        loadedDrafts = drafts
        loadedCache = cache
        mtp = LlamaMtp(
            model: model, target: context, drafts: drafts, contextTokens: LlamaCppModel.contextTokens,
            batchSize: Self.batchSize, cache: cache)
        publishStatsLocked()
        lastLoadSeconds = Date().timeIntervalSince(started)
        return (model, context)
    }

    /// After a failed decode the context's contents are unknown: start the
    /// next prompt from nothing.
    private func forgetCacheLocked(_ context: OpaquePointer) {
        llama_memory_clear(llama_get_memory(context), true)
        mtp?.clear()
        cached.removeAll()
    }

    private func saveCheckpointLocked(_ context: OpaquePointer, tokens: [llama_token]) {
        checkpoint = nil
        let size = llama_state_seq_get_size(context, 0)
        guard size > 0 else { return }
        var state = [UInt8](repeating: 0, count: size)
        let written = state.withUnsafeMutableBufferPointer { buffer in
            llama_state_seq_get_data(context, buffer.baseAddress, size, 0)
        }
        guard written == size else { return }
        let draft = mtp?.save()
        if mtp != nil, draft == nil { return }
        checkpoint = (tokens, state, draft)
    }

    /// Puts a saved state back as sequence 0; false (and an empty context)
    /// when llama.cpp refuses it.
    private func restoreLocked(_ context: OpaquePointer, _ state: [UInt8]) -> Bool {
        llama_memory_clear(llama_get_memory(context), true)
        let read = state.withUnsafeBufferPointer { buffer in
            llama_state_seq_set_data(context, buffer.baseAddress, buffer.count, 0)
        }
        if read == 0 {
            llama_memory_clear(llama_get_memory(context), true)
            return false
        }
        return true
    }

    /// Puts the draft cache saved with a checkpoint back; true without
    /// drafting, false when drafting is on and nothing (usable) was saved.
    private func restoreDraftLocked(_ saved: (state: [UInt8], pending: [Float])?) -> Bool {
        guard let mtp else { return true }
        guard let saved else { return false }
        return mtp.restore(saved)
    }

    /// How many tokens `a` and `b` share at the start.
    static func commonPrefix(_ a: [llama_token], _ b: [llama_token]) -> Int {
        var count = 0
        let limit = min(a.count, b.count)
        while count < limit, a[count] == b[count] { count += 1 }
        return count
    }

    private func freeLocked() {
        cached.removeAll()
        checkpoint = nil
        mtp = nil  // frees the draft context before the model
        publishStatsLocked()
        if let context { llama_free(context) }
        if let model { llama_model_free(model) }
        context = nil
        model = nil
        path = nil
    }

    // MARK: Helpers

    private static func sampler(temperature: Float) -> UnsafeMutablePointer<llama_sampler> {
        let chain = llama_sampler_chain_init(llama_sampler_chain_default_params())!
        if temperature <= 0.01 {
            llama_sampler_chain_add(chain, llama_sampler_init_greedy())
        } else {
            // Top-k first, as llama.cpp's own tools do: top-p alone sorts
            // all ~248K vocabulary entries for every token, CPU time the
            // phone spends between GPU passes.
            llama_sampler_chain_add(chain, llama_sampler_init_top_k(40))
            llama_sampler_chain_add(chain, llama_sampler_init_top_p(0.95, 1))
            llama_sampler_chain_add(chain, llama_sampler_init_temp(temperature))
            llama_sampler_chain_add(chain, llama_sampler_init_dist(UInt32.random(in: 0...UInt32.max)))
        }
        return chain
    }

    /// The most likely token the grammar allows. Most tokens are allowed
    /// anyway, so the best one is checked alone first and the whole
    /// vocabulary only when it isn't (llama.cpp's own sampler does the
    /// same): with ~150k tokens, filtering every step would cost much of
    /// the phone's speed.
    private static func constrainedGreedy(
        context: OpaquePointer, vocab: OpaquePointer, grammar: UnsafeMutablePointer<llama_sampler>
    ) -> llama_token {
        let count = Int(llama_vocab_n_tokens(vocab))
        guard count > 0, let logits = llama_get_logits_ith(context, -1) else {
            return llama_vocab_eos(vocab)
        }
        var best = 0
        for index in 1..<count where logits[index] > logits[best] { best = index }
        var single = llama_token_data(id: llama_token(best), logit: logits[best], p: 0)
        let allowed = withUnsafeMutablePointer(to: &single) { pointer -> Bool in
            var array = llama_token_data_array(data: pointer, size: 1, selected: -1, sorted: false)
            llama_sampler_apply(grammar, &array)
            return pointer.pointee.logit.isFinite
        }
        var token = llama_token(best)
        if !allowed {
            var candidates = (0..<count).map {
                llama_token_data(id: llama_token($0), logit: logits[$0], p: 0)
            }
            let pick = candidates.withUnsafeMutableBufferPointer { buffer -> llama_token? in
                var array = llama_token_data_array(
                    data: buffer.baseAddress, size: buffer.count, selected: -1, sorted: false)
                llama_sampler_apply(grammar, &array)
                var pick = 0
                for index in 1..<buffer.count where buffer[index].logit > buffer[pick].logit {
                    pick = index
                }
                return buffer[pick].logit.isFinite ? buffer[pick].id : nil
            }
            // Nothing allowed (shouldn't happen): end the answer rather than
            // feed the grammar a token it rejects, which aborts llama.cpp.
            guard let pick else { return llama_vocab_eos(vocab) }
            token = pick
        }
        llama_sampler_accept(grammar, token)
        return token
    }

    private static func tokenize(_ text: String, vocab: OpaquePointer) throws -> [llama_token] {
        let length = Int32(text.utf8.count)
        var tokens = [llama_token](repeating: 0, count: Int(length) + 16)
        var count = llama_tokenize(vocab, text, length, &tokens, Int32(tokens.count), false, true)
        if count < 0 {
            tokens = [llama_token](repeating: 0, count: Int(-count))
            count = llama_tokenize(vocab, text, length, &tokens, Int32(tokens.count), false, true)
        }
        guard count >= 0 else {
            throw AiModelError.Engine(reason: "Could not tokenize the prompt.")
        }
        return Array(tokens.prefix(Int(count)))
    }

    private static func piece(_ token: llama_token, vocab: OpaquePointer) -> [UInt8] {
        var buffer = [CChar](repeating: 0, count: 64)
        var count = llama_token_to_piece(vocab, token, &buffer, Int32(buffer.count), 0, false)
        if count < 0 {
            buffer = [CChar](repeating: 0, count: Int(-count))
            count = llama_token_to_piece(vocab, token, &buffer, Int32(buffer.count), 0, false)
        }
        guard count > 0 else { return [] }
        return buffer.prefix(Int(count)).map { UInt8(bitPattern: $0) }
    }

    /// What iOS still lets this app allocate (nil off iOS).
    static func availableMemory() -> UInt64? {
        #if os(iOS)
            return UInt64(os_proc_available_memory())
        #else
            return nil
        #endif
    }
}

/// One line for AI Lab: the backends llama.cpp found (Metal on the phone).
enum LlamaProbe {
    static func describe() -> String {
        _ = LlamaRuntime.shared  // initialises the backends once
        var devices: [String] = []
        for index in 0..<ggml_backend_dev_count() {
            guard let device = ggml_backend_dev_get(index) else { continue }
            devices.append(String(cString: ggml_backend_dev_name(device)))
        }
        return devices.isEmpty ? "No backends" : devices.joined(separator: ", ")
    }
}

/// The K/V cache format of a llama.cpp context. llama.cpp's own quantised
/// cache types, as a first look on Metal at an idea from the 1060 engine
/// (8-bit K with 4-bit V held quality there at 64K and 120K tokens). Lossy
/// apart from f16, so greedy answers may differ; f16 stays the default.
enum LlamaKvCache: Int, CaseIterable, Sendable {
    case f16 = 0
    case q8 = 1
    case k8v4 = 2

    var label: String {
        switch self {
        case .f16: "16-bit (default)"
        case .q8: "8-bit K and V"
        case .k8v4: "8-bit K, 4-bit V"
        }
    }

    var idSuffix: String {
        switch self {
        case .f16: ""
        case .q8: "+kv8"
        case .k8v4: "+k8v4"
        }
    }

    var nameSuffix: String {
        switch self {
        case .f16: ""
        case .q8: ", K/V 8-bit"
        case .k8v4: ", K 8-bit V 4-bit"
        }
    }

    /// Sets the cache types; a quantised V cache needs flash attention.
    func apply(to params: inout llama_context_params) {
        switch self {
        case .f16:
            return
        case .q8:
            params.type_k = GGML_TYPE_Q8_0
            params.type_v = GGML_TYPE_Q8_0
        case .k8v4:
            params.type_k = GGML_TYPE_Q8_0
            params.type_v = GGML_TYPE_Q4_0
        }
        params.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_ENABLED
    }
}
