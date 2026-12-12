import Foundation
import llama

/// Multi-token prediction (MTP) drafting for Bonsai on the phone: the
/// model's own predictor layer (Qwen3.5's "nextn" layer, kept in a GGUF made
/// for it) guesses the next one or two tokens, and one pass of the full
/// model checks the guesses together with the token it was going to read
/// anyway. Decoding reads every weight once per pass, and the phone's memory
/// speed is the limit (the 9B already reads ~90% of what it can), so each
/// accepted guess is a token without a weight pass of its own. A greedy
/// answer is the same text with or without drafting; only the speed changes.
///
/// This is llama.cpp's own MTP driver (common/speculative.cpp,
/// `common_speculative_impl_draft_mtp`, b12596) for one sequence, written
/// against the C API the XCFramework exports: the draft context
/// (`LLAMA_CONTEXT_TYPE_MTP`) runs on the target model's weights and keeps
/// its own KV cache, paired position by position with the target's hidden
/// state (`h_nextn`) of the position before. The 1060 lab found that one
/// draft wins on ordinary chats and two on predictable text; AI Lab lets
/// both be tried.
///
/// Not thread-safe: `LlamaRuntime` holds its lock around every call.
final class LlamaMtp {
    let context: OpaquePointer
    let drafts: Int
    private let width: Int
    private let batch: OpaquePointer
    /// The target's hidden state at the position before the next token the
    /// target reads (llama.cpp's `pending_h`).
    private(set) var pending: [Float]
    /// The target's hidden rows of the last verify pass, for `accept`.
    private var verifyRows: [Float] = []

    /// Draft guesses made and accepted since the model loaded, for the screen.
    private(set) var drafted = 0
    private(set) var accepted = 0

    /// nil when the model has no MTP layer or llama.cpp refuses the context.
    init?(
        model: OpaquePointer, target: OpaquePointer, drafts: Int, contextTokens: UInt32, batchSize: Int,
        cache: LlamaKvCache = .f16
    ) {
        guard drafts > 0, llama_model_n_layer_nextn(model) > 0 else { return nil }
        var params = llama_context_default_params()
        params.n_ctx = contextTokens
        params.n_batch = UInt32(batchSize)
        params.n_ubatch = UInt32(batchSize)
        params.ctx_type = LLAMA_CONTEXT_TYPE_MTP
        params.n_rs_seq = 0
        // The draft cache uses the target's K/V format (the same reload covers both).
        cache.apply(to: &params)
        let cores = Int32(max(1, ProcessInfo.processInfo.activeProcessorCount - 2))
        params.n_threads = cores
        params.n_threads_batch = cores
        guard let context = llama_init_from_model(model, params) else { return nil }
        guard let batch = llama_batch_ext_init(context) else {
            llama_free(context)
            return nil
        }
        self.context = context
        self.batch = batch
        self.drafts = drafts
        width = Int(llama_model_n_embd_out(model))
        pending = [Float](repeating: 0, count: width)
        // The target hands over its hidden state for every token it reads;
        // the draft context outputs its own only where asked.
        llama_set_embeddings_nextn(target, true, false)
        llama_set_embeddings_nextn(context, true, true)
    }

    deinit {
        llama_batch_ext_free(batch)
        llama_free(context)
    }

    /// After the target read `tokens` at positions `start...`: the draft
    /// context reads the same tokens at the same positions, each paired with
    /// the target's hidden state one position earlier (llama.cpp's
    /// `process`). Keeps the target's rows for `accept`.
    func catchUp(target: OpaquePointer, tokens: ArraySlice<llama_token>, start: Int) -> Bool {
        let count = tokens.count
        guard count > 0 else { return true }
        var states = pending
        states.reserveCapacity(count * width)
        var rows = [Float]()
        rows.reserveCapacity(count * width)
        for k in 0..<count {
            guard let h = llama_get_embeddings_nextn_ith(target, Int32(k)) else { return false }
            let row = UnsafeBufferPointer(start: h, count: width)
            rows.append(contentsOf: row)
            if k < count - 1 { states.append(contentsOf: row) }
        }
        llama_batch_ext_clear(batch)
        let ok = states.withUnsafeBufferPointer { buffer -> Bool in
            for (k, token) in tokens.enumerated() {
                let index = llama_batch_ext_add_token(batch, 0, token)
                guard index >= 0 else { return false }
                var position = llama_pos(start + k)
                _ = llama_batch_ext_set_pos(batch, index, &position)
                _ = llama_batch_ext_set_embd_state(
                    batch, index,
                    llama_embd(data: buffer.baseAddress! + k * width, n_rows: 1, n_embd: width))
                _ = llama_batch_ext_set_output_logits(batch, index, false)
            }
            return llama_process(context, LLAMA_PROCESS_TYPE_DECODE, batch) == 0
        }
        verifyRows = rows
        pending = Array(rows[(count - 1) * width..<count * width])
        return ok
    }

    /// Up to `drafts` guesses after `last`, the token the target reads next
    /// at `position`. Greedy: the draft layer's most likely token each step.
    /// The draft region of the cache is removed again before returning, so
    /// the verify pass's catch-up writes it from the target's own states.
    func draft(after last: llama_token, at position: Int, vocab: Int) -> [llama_token] {
        var guesses: [llama_token] = []
        var token = last
        var state = pending
        for step in 0..<drafts {
            llama_batch_ext_clear(batch)
            let processed = state.withUnsafeBufferPointer { buffer -> Bool in
                let index = llama_batch_ext_add_token(batch, 0, token)
                guard index >= 0 else { return false }
                var pos = llama_pos(position + step)
                _ = llama_batch_ext_set_pos(batch, index, &pos)
                _ = llama_batch_ext_set_embd_state(
                    batch, index, llama_embd(data: buffer.baseAddress, n_rows: 1, n_embd: width))
                _ = llama_batch_ext_set_output_logits(batch, index, true)
                return llama_process(context, LLAMA_PROCESS_TYPE_DECODE, batch) == 0
            }
            guard processed, let logits = llama_get_logits_ith(context, 0) else { break }
            var best = 0
            for index in 1..<vocab where logits[index] > logits[best] { best = index }
            token = llama_token(best)
            guesses.append(token)
            guard step + 1 < drafts, let h = llama_get_embeddings_nextn_ith(context, 0) else { break }
            state = Array(UnsafeBufferPointer(start: h, count: width))
        }
        _ = llama_memory_seq_rm(llama_get_memory(context), 0, llama_pos(position), -1)
        drafted += guesses.count
        return guesses
    }

    /// The target accepted `count` of the guesses of the last verify pass:
    /// cut the draft cache after them and carry the target's state at the
    /// last accepted position (llama.cpp's `accept`).
    func accept(_ count: Int, guessed: Int, firstPosition: Int) {
        accepted += count
        let keep = firstPosition + 1 + count
        _ = llama_memory_seq_rm(llama_get_memory(context), 0, llama_pos(keep), -1)
        let row = min(count, verifyRows.count / width - 1)
        if row >= 0 {
            pending = Array(verifyRows[row * width..<(row + 1) * width])
        }
    }

    /// Empties the draft cache (the target's was cleared too).
    func clear() {
        llama_memory_clear(llama_get_memory(context), true)
        pending = [Float](repeating: 0, count: width)
        verifyRows = []
    }

    /// The draft cache and carried state, saved with the target's checkpoint.
    func save() -> (state: [UInt8], pending: [Float])? {
        let size = llama_state_seq_get_size(context, 0)
        guard size > 0 else { return nil }
        var state = [UInt8](repeating: 0, count: size)
        let written = state.withUnsafeMutableBufferPointer { buffer in
            llama_state_seq_get_data(context, buffer.baseAddress, size, 0)
        }
        return written == size ? (state, pending) : nil
    }

    func restore(_ saved: (state: [UInt8], pending: [Float])) -> Bool {
        llama_memory_clear(llama_get_memory(context), true)
        let read = saved.state.withUnsafeBufferPointer { buffer in
            llama_state_seq_set_data(context, buffer.baseAddress, buffer.count, 0)
        }
        guard read != 0 else {
            clear()
            return false
        }
        pending = saved.pending
        return true
    }
}
