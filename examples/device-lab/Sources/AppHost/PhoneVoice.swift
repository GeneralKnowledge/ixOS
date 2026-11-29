@preconcurrency import AVFoundation
@preconcurrency import ForgeFFI
import Foundation
@preconcurrency import Speech

/// Talk's microphone and voice on the iPhone (VoiceChatModel).
///
/// One audio engine does both, with Apple's voice processing on (the echo
/// canceller FaceTime uses). Replies are synthesised into audio buffers and
/// played through that same engine, so the canceller knows exactly what the
/// speaker is playing and takes it out of the microphone: you can talk over
/// a reply, and the phone doesn't hear itself as you.
///
/// Speech recognition runs on the phone when it supports your language
/// (`recognitionOnDevice`); otherwise iOS sends the audio to Apple.
@MainActor
final class PhoneVoice: NSObject, VoiceIO {
    enum Failure: LocalizedError {
        case microphoneDenied
        case speechDenied
        case noRecognizer

        var errorDescription: String? {
            switch self {
            case .microphoneDenied:
                "Talk needs the microphone. Turn it on in Settings, Device Lab."
            case .speechDenied:
                "Talk needs speech recognition. Turn it on in Settings, Device Lab."
            case .noRecognizer:
                "Speech recognition isn't available for this phone's language."
            }
        }
    }

    private(set) var heard = ""
    private(set) var heardStartedAt: Date?
    private(set) var heardChangedAt: Date?
    private(set) var level: Float = 0
    private(set) var recognitionOnDevice = false

    var voiceName: String { voice?.name ?? "System voice" }
    var isSpeaking: Bool { synthesizing || !queue.isEmpty || output.pending > 0 }

    private let engine = AVAudioEngine()
    private let player = AVAudioPlayerNode()
    private let synthesizer = AVSpeechSynthesizer()
    private let voice = PhoneVoice.bestVoice()
    /// Replies play in this format; synthesised buffers are converted to it.
    private let playFormat = AVAudioFormat(standardFormatWithSampleRate: 24_000, channels: 1)!
    private let input = RecognitionInput()
    private let output: SpeechOutput

    private var recognizer: SFSpeechRecognizer?
    private var task: SFSpeechRecognitionTask?
    /// Bumped for each recognition task, so a late result from an old one
    /// is ignored.
    private var recognition = 0
    /// What earlier tasks heard, when one ended while you were mid-turn.
    private var carried = ""
    private var running = false

    private var queue: [String] = []
    private var synthesizing = false
    /// The piece being synthesised now.
    private var synthesizingUtterance: ObjectIdentifier?
    /// Bumped by `stopSpeaking`, so buffers of a stopped reply are dropped.
    private var speech = 0

    override init() {
        output = SpeechOutput(player: player, format: playFormat)
        super.init()
        synthesizer.delegate = self
    }

    func start() async throws {
        guard !running else { return }
        guard await AVAudioApplication.requestRecordPermission() else {
            throw Failure.microphoneDenied
        }
        guard await Self.speechAuthorization() == .authorized else { throw Failure.speechDenied }
        guard let recognizer = SFSpeechRecognizer(), recognizer.isAvailable else {
            throw Failure.noRecognizer
        }
        self.recognizer = recognizer
        recognitionOnDevice = recognizer.supportsOnDeviceRecognition

        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker])
        try session.setActive(true)

        // Voice processing (echo cancellation) on the input also switches it
        // on for the output; it must be set before the engine starts.
        try engine.inputNode.setVoiceProcessingEnabled(true)
        if player.engine == nil {
            engine.attach(player)
        }
        engine.connect(player, to: engine.mainMixerNode, format: playFormat)

        let inputNode = engine.inputNode
        let format = inputNode.outputFormat(forBus: 0)
        let input = input
        inputNode.removeTap(onBus: 0)
        inputNode.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buffer, _ in
            input.append(buffer)
            let level = Self.level(of: buffer)
            Task { @MainActor in self?.level = level }
        }
        engine.prepare()
        try engine.start()
        player.play()
        running = true
        startRecognition()
    }

    func stop() {
        guard running else { return }
        running = false
        stopSpeaking()
        task?.cancel()
        task = nil
        input.set(nil)
        engine.inputNode.removeTap(onBus: 0)
        player.stop()
        engine.stop()
        level = 0
        clearState()
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    func clearHeard() {
        clearState()
        if running { startRecognition() }
    }

    func speak(_ text: String) {
        queue.append(text)
        synthesizeNext()
    }

    func stopSpeaking() {
        speech += 1
        queue.removeAll()
        synthesizing = false
        synthesizingUtterance = nil
        synthesizer.stopSpeaking(at: .immediate)
        output.stop()
        if running { player.play() }
    }

    // MARK: Listening

    private func clearState() {
        heard = ""
        carried = ""
        heardStartedAt = nil
        heardChangedAt = nil
    }

    private func startRecognition() {
        task?.cancel()
        guard let recognizer else { return }
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        request.addsPunctuation = true
        if recognizer.supportsOnDeviceRecognition {
            request.requiresOnDeviceRecognition = true
        }
        input.set(request)
        recognition += 1
        let id = recognition
        task = recognizer.recognitionTask(with: request) { [weak self] result, error in
            let text = result?.bestTranscription.formattedString
            let ended = error != nil || (result?.isFinal ?? false)
            Task { @MainActor in self?.recognized(text, ended: ended, task: id) }
        }
    }

    private func recognized(_ text: String?, ended: Bool, task id: Int) {
        guard id == recognition, running else { return }
        if let text, !text.isEmpty {
            let whole = carried.isEmpty ? text : carried + " " + text
            if whole != heard {
                if heard.isEmpty { heardStartedAt = Date() }
                heard = whole
                heardChangedAt = Date()
            }
        }
        if ended {
            // A task ends on its own after a long stretch or an error; keep
            // what it heard and listen on with a new one.
            carried = heard
            startRecognition()
        }
    }

    private static func speechAuthorization() async -> SFSpeechRecognizerAuthorizationStatus {
        let status = SFSpeechRecognizer.authorizationStatus()
        guard status == .notDetermined else { return status }
        return await withCheckedContinuation { continuation in
            SFSpeechRecognizer.requestAuthorization { continuation.resume(returning: $0) }
        }
    }

    /// The buffer's loudness, 0 to 1, roughly as a person hears it.
    nonisolated private static func level(of buffer: AVAudioPCMBuffer) -> Float {
        guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return 0 }
        var sum: Float = 0
        for i in 0..<Int(buffer.frameLength) {
            sum += samples[i] * samples[i]
        }
        let rms = (sum / Float(buffer.frameLength)).squareRoot()
        let decibels = 20 * log10(max(rms, 0.000_01))
        return max(0, min(1, (decibels + 60) / 60))
    }

    // MARK: Speaking

    private func synthesizeNext() {
        guard running, !synthesizing, !queue.isEmpty else { return }
        let text = queue.removeFirst()
        synthesizing = true
        let utterance = AVSpeechUtterance(string: text)
        utterance.voice = voice
        utterance.rate = AVSpeechUtteranceDefaultSpeechRate
        let id = speech
        let piece = ObjectIdentifier(utterance)
        synthesizingUtterance = piece
        let output = output
        synthesizer.write(utterance) { [weak self] buffer in
            guard let pcm = buffer as? AVAudioPCMBuffer else { return }
            if pcm.frameLength == 0 {
                // The last, empty buffer: this piece is synthesised.
                Task { @MainActor in self?.synthesized(piece) }
                return
            }
            output.play(pcm, speech: id)
        }
    }

    /// `piece` is synthesised (its last buffer, or the delegate's finish,
    /// whichever comes first): on to the next.
    fileprivate func synthesized(_ piece: ObjectIdentifier) {
        guard piece == synthesizingUtterance else { return }
        synthesizingUtterance = nil
        synthesizing = false
        synthesizeNext()
    }

    /// The best installed voice for the phone's language: Premium, then
    /// Enhanced, then the default, never a novelty voice (Pocket Library's
    /// read-aloud ranks the same way).
    private static func bestVoice() -> AVSpeechSynthesisVoice? {
        let language = AVSpeechSynthesisVoice.currentLanguageCode()
        let base = language.split(separator: "-").first.map(String.init) ?? language
        let voices = AVSpeechSynthesisVoice.speechVoices()
            .filter { !$0.voiceTraits.contains(.isNoveltyVoice) }
        func best(_ matching: (AVSpeechSynthesisVoice) -> Bool) -> AVSpeechSynthesisVoice? {
            voices.filter(matching).max { $0.quality.rawValue < $1.quality.rawValue }
        }
        return best { $0.language == language }
            ?? best { $0.language.hasPrefix(base) }
            ?? AVSpeechSynthesisVoice(language: language)
    }
}

extension PhoneVoice: AVSpeechSynthesizerDelegate {
    nonisolated func speechSynthesizer(
        _ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance
    ) {
        let piece = ObjectIdentifier(utterance)
        Task { @MainActor in self.synthesized(piece) }
    }
}

/// The recognition request the microphone feeds. The tap runs on an audio
/// thread, so the request is swapped under a lock.
private final class RecognitionInput: @unchecked Sendable {
    private let lock = NSLock()
    private var request: SFSpeechAudioBufferRecognitionRequest?

    func set(_ request: SFSpeechAudioBufferRecognitionRequest?) {
        lock.lock()
        let old = self.request
        self.request = request
        lock.unlock()
        old?.endAudio()
    }

    func append(_ buffer: AVAudioPCMBuffer) {
        lock.lock()
        let request = self.request
        lock.unlock()
        request?.append(buffer)
    }
}

/// Plays synthesised speech through the engine's player node. Called from
/// the synthesiser's own thread; counts the buffers still to play.
private final class SpeechOutput: @unchecked Sendable {
    private let player: AVAudioPlayerNode
    private let format: AVAudioFormat
    private let lock = NSLock()
    private var converters: [AVAudioFormat: AVAudioConverter] = [:]
    private var waiting = 0
    /// Buffers of an older reply than this are dropped.
    private var current = 0

    init(player: AVAudioPlayerNode, format: AVAudioFormat) {
        self.player = player
        self.format = format
    }

    var pending: Int {
        lock.lock()
        defer { lock.unlock() }
        return waiting
    }

    func stop() {
        lock.lock()
        current += 1
        waiting = 0
        lock.unlock()
        player.stop()
    }

    func play(_ buffer: AVAudioPCMBuffer, speech id: Int) {
        lock.lock()
        // `stop` bumps `current`; a reply started after it carries the new
        // number, so only buffers of a stopped reply fall behind.
        if id > current { current = id }
        guard id == current, let converted = convert(buffer) else {
            lock.unlock()
            return
        }
        waiting += 1
        lock.unlock()
        player.scheduleBuffer(converted) { [weak self] in
            guard let self else { return }
            self.lock.lock()
            if id == self.current { self.waiting = max(0, self.waiting - 1) }
            self.lock.unlock()
        }
    }

    /// `buffer` in the player's format (called with the lock held).
    private func convert(_ buffer: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
        if buffer.format == format { return buffer }
        let converter: AVAudioConverter
        if let existing = converters[buffer.format] {
            converter = existing
        } else {
            guard let made = AVAudioConverter(from: buffer.format, to: format) else { return nil }
            converters[buffer.format] = made
            converter = made
        }
        let ratio = format.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 1024
        guard let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { return nil }
        var given = false
        var error: NSError?
        let status = converter.convert(to: out, error: &error) { _, inputStatus in
            if given {
                inputStatus.pointee = .noDataNow
                return nil
            }
            given = true
            inputStatus.pointee = .haveData
            return buffer
        }
        guard status != .error, error == nil, out.frameLength > 0 else { return nil }
        return out
    }
}

extension VoiceChatModel {
    /// Talk on the phone: Apple's on-device model, and each Bonsai model
    /// AI Lab can run (it must be downloaded in Bonsai on iPhone first).
    static func live() -> VoiceChatModel {
        var choices = [
            Choice(id: "apple", name: "Apple on-device") { ForgeAppleModel() }
        ]
        for file in LlamaModelFile.catalogue {
            choices.append(Choice(id: file.id, name: file.name) { LlamaCppModel(file: file) })
        }
        return VoiceChatModel(io: PhoneVoice(), choices: choices)
    }
}
