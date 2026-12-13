import ForgeFFI
import Foundation
import RelayApp
import RelayFFI

/// Bonsai (llama.cpp, the same `LlamaRuntime` AI Lab uses) as an engine for
/// Relay's assistant and companion. Relay has its own copy of the model
/// types (RelayFFI), so this adapter speaks those and hands llama.cpp
/// Relay's sink through `LlamaSink`. Marked as needing the GPU: llama.cpp
/// runs every layer on Metal, which iOS revokes while the phone is locked,
/// so Relay's Rust stands it down there (the laptop takes over if set up).
final class RelayBonsaiModel: RelayFFI.AiModel, @unchecked Sendable {
    let file: LlamaModelFile

    init(file: LlamaModelFile) {
        self.file = file
    }

    func describe() -> RelayFFI.AiModelInfo {
        let ready = file.isDownloaded
        return RelayFFI.AiModelInfo(
            id: file.id, name: file.name, available: ready,
            unavailableReason: ready ? nil : "Download it in Device Lab's AI Lab first.",
            contextTokens: LlamaCppModel.contextTokens)
    }

    func generate(request: RelayFFI.AiRequest, sink: RelayFFI.TextSink) async throws {
        guard let path = file.localURL?.path, file.isDownloaded else {
            throw RelayFFI.AiModelError.Unavailable(reason: "Download it in Device Lab's AI Lab first.")
        }
        let turns = request.messages.map { message in
            switch message.role {
            case .system: (role: "system", content: message.content)
            case .user: (role: "user", content: message.content)
            case .assistant: (role: "assistant", content: message.content)
            }
        }
        do {
            try LlamaRuntime.shared.generate(
                path: path, prompt: LlamaCppModel.chatML(turns: turns),
                maxTokens: Int(request.maxTokens), temperature: Float(request.temperature),
                grammar: nil, sink: sink)
        } catch let failure as ForgeFFI.AiModelError {
            throw Self.relayError(failure)
        }
    }

    /// The same failure in Relay's type, so its assistant words it.
    private static func relayError(_ failure: ForgeFFI.AiModelError) -> RelayFFI.AiModelError {
        switch failure {
        case .Unavailable(let reason): .Unavailable(reason: reason)
        case .Refused(let reason): .Refused(reason: reason)
        case .ContextTooLong(let reason): .ContextTooLong(reason: reason)
        case .Busy(let reason): .Busy(reason: reason)
        case .Stopped: .Stopped
        case .Engine(let reason): .Engine(reason: reason)
        }
    }

    /// Bonsai 4B and 9B, as Relay's engine picker lists them (each says
    /// when it isn't downloaded yet).
    static var choices: [AssistantEngineChoice] {
        LlamaModelFile.catalogue.map {
            AssistantEngineChoice(model: RelayBonsaiModel(file: $0), phoneGpu: true)
        }
    }
}

extension RelayFFI.TextSink: LlamaSink {}

/// The iPhone's microphone and voice (Talk's) for Relay's companion.
extension PhoneVoice: CompanionVoice {}
