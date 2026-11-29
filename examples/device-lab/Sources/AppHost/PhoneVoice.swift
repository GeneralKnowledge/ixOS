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
    /// Known before Start, so the screen can say up front when what you say
    /// goes to Apple's servers.
    var recognitionOnDevice: Bool { recognizer?.supportsOnDeviceRecognition ?? false }
    /// Set when listening has broken down for good (recognition keeps
    /// failing, or the audio engine can't restart); Talk then ends.
    private(set) var problem: String?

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
    /// Recognition failures in a row, for a bounded retry.
    private var recognitionFailures = 0
    private var configurationObserver: NSObjectProtocol?
    private var interruptionObserver: NSObjectProtocol?

    private var queue: [String] = []
    private var synthesizing = false
    /// The piece being synthesised now.
    private var synthesizingUtterance: ObjectIdentifier?
    /// Bumped by `stopSpeaking`, so buffers of a stopped reply are dropped.
    private var speech = 0

    override init() {
        output = SpeechOutput(player: player, format: playFormat)
        recognizer = SFSpeechRecognizer()
        super.init()
        synthesizer.delegate = self
    }

    func start() async throws {
        guard !running else { return }
        guard await AVAudioApplication.requestRecordPermission() else {
            throw Failure.microphoneDenied
        }
        guard await Self.speechAuthorization() == .authorized else { throw Failure.speechDenied }
        if recognizer == nil { recognizer = SFSpeechRecognizer() }
        guard let recognizer, recognizer.isAvailable else {
            throw Failure.noRecognizer
        }
        problem = nil
        recognitionFailures = 0

        let session = AVAudioSession.sharedInstance()
        var tapInstalled = false
        do {
            try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker])
            try session.setActive(true)

            // Voice processing (echo cancellation) on the input also switches
            // it on for the output; it must be set before the engine starts.
            try engine.inputNode.setVoiceProcessingEnabled(true)
            if player.engine == nil {
                engine.attach(player)
            }
            engine.connect(player, to: engine.mainMixerNode, format: playFormat)

            let inputNode = engine.inputNode
            let format = inputNode.outputFormat(forBus: 0)
            inputNode.removeTap(onBus: 0)
            inputNode.installTap(
                onBus: 0, bufferSize: 1024, format: format, block: Self.tapBlock(input: input, voice: self))
            tapInstalled = true
            engine.prepare()
            try engine.start()
        } catch {
            // Leave nothing half on: other apps' audio comes back.
            if tapInstalled { engine.inputNode.removeTap(onBus: 0) }
            engine.stop()
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
            throw error
        }
        player.play()
        running = true
        configurationObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.engineChanged() }
        }
        // A call, Siri or an alarm takes the audio: end Talk and say why,
        // rather than look as if it were still listening.
        interruptionObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification, object: nil, queue: .main
        ) { [weak self] note in
            let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            guard raw.flatMap(AVAudioSession.InterruptionType.init(rawValue:)) == .began else { return }
            MainActor.assumeIsolated {
                guard let self, self.running else { return }
                self.problem = "Talk stopped because a call or another app took the audio. Start Talking again."
            }
        }
        startRecognition()
    }

    /// The microphone tap. Built outside the main actor: iOS calls it on an
    /// audio thread, and a closure formed on the main actor would be
    /// checked for it there and trap.
    nonisolated private static func tapBlock(
        input: RecognitionInput, voice: PhoneVoice
    ) -> AVAudioNodeTapBlock {
        { [ref = WeakVoice(voice)] buffer, _ in
            input.append(buffer)
            let level = Self.level(of: buffer)
            Task { @MainActor in ref.voice?.level = level }
        }
    }

    /// A route change (headphones, Bluetooth) stopped the engine: start it
    /// again, or end Talk with a reason.
    private func engineChanged() {
        guard running, !engine.isRunning else { return }
        do {
            engine.prepare()
            try engine.start()
            player.play()
        } catch {
            problem = "The audio stopped when the sound route changed. Start Talking again."
        }
    }

    func stop() {
        guard running else { return }
        running = false
        if let configurationObserver {
            NotificationCenter.default.removeObserver(configurationObserver)
        }
        configurationObserver = nil
        if let interruptionObserver {
            NotificationCenter.default.removeObserver(interruptionObserver)
        }
        interruptionObserver = nil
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
        task = recognizer.recognitionTask(
            with: request, resultHandler: Self.resultHandler(voice: self, task: id))
    }

    /// Recognition results arrive on a queue of Speech's own; built outside
    /// the main actor for the same reason as `tapBlock`.
    nonisolated private static func resultHandler(
        voice: PhoneVoice, task id: Int
    ) -> (SFSpeechRecognitionResult?, Error?) -> Void {
        { [ref = WeakVoice(voice)] result, error in
            let text = result?.bestTranscription.formattedString
            let final = result?.isFinal ?? false
            let failure = error.map { $0.localizedDescription }
            // "No speech detected" after a quiet spell is not a fault.
            let quiet = (error as NSError?).map {
                $0.domain == "kAFAssistantErrorDomain" && $0.code == 1110
            } ?? false
            Task { @MainActor in
                ref.voice?.recognized(text, final: final, failure: failure, quiet: quiet, task: id)
            }
        }
    }

    private func recognized(
        _ text: String?, final: Bool, failure: String?, quiet: Bool, task id: Int
    ) {
        guard id == recognition, running else { return }
        if let text, !text.isEmpty {
            recognitionFailures = 0
            let whole = carried.isEmpty ? text : carried + " " + text
            if whole != heard {
                if heard.isEmpty { heardStartedAt = Date() }
                heard = whole
                heardChangedAt = Date()
            }
        }
        if failure != nil, quiet {
            // Nobody spoke for a while: listen on, without counting it as a
            // failure (Talk is meant to sit quietly and speak up).
            carried = heard
            startRecognition()
        } else if let failure {
            // Keep what was heard and try again a few times, a little later
            // each time; then give up and say why rather than loop.
            carried = heard
            recognitionFailures += 1
            guard recognitionFailures <= 3 else {
                problem = "Speech recognition stopped working: \(failure)"
                return
            }
            let delay = Double(recognitionFailures) * 0.5
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(delay))
                guard let self, self.running, self.recognition == id else { return }
                self.startRecognition()
            }
        } else if final {
            // A task ends on its own after a long stretch: keep what it
            // heard and listen on with a new one.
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
        synthesizer.write(
            utterance, toBufferCallback: Self.bufferCallback(voice: self, output: output, speech: id, piece: piece))
    }

    /// Synthesised audio arrives on the synthesiser's own thread; built
    /// outside the main actor for the same reason as `tapBlock`.
    nonisolated private static func bufferCallback(
        voice: PhoneVoice, output: SpeechOutput, speech id: Int, piece: ObjectIdentifier
    ) -> AVSpeechSynthesizer.BufferCallback {
        { [ref = WeakVoice(voice)] buffer in
            guard let pcm = buffer as? AVAudioPCMBuffer else { return }
            if pcm.frameLength == 0 {
                // The last, empty buffer: this piece is synthesised.
                Task { @MainActor in ref.voice?.synthesized(piece) }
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
final class RecognitionInput: @unchecked Sendable {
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
        // Held across the append, so `set` never ends a request while a
        // buffer is still going into it.
        lock.lock()
        defer { lock.unlock() }
        request?.append(buffer)
    }
}

/// Plays synthesised speech through the engine's player node. Called from
/// the synthesiser's own thread; counts the buffers still to play.
final class SpeechOutput: @unchecked Sendable {
    private let player: AVAudioPlayerNode
    private let format: AVAudioFormat
    /// Serialises scheduling with `stop`, so a stopped reply's buffer can't
    /// be scheduled after the player was flushed.
    private let lock = NSLock()
    /// Guards the count only: the player calls back on its own thread, and
    /// may do so while `stop` holds `lock`.
    private let countLock = NSLock()
    private var converters: [AVAudioFormat: AVAudioConverter] = [:]
    private var waiting = 0
    /// Buffers of an older reply than this are dropped.
    private var current = 0

    init(player: AVAudioPlayerNode, format: AVAudioFormat) {
        self.player = player
        self.format = format
    }

    var pending: Int {
        countLock.lock()
        defer { countLock.unlock() }
        return waiting
    }

    func stop() {
        lock.lock()
        defer { lock.unlock() }
        current += 1
        countLock.lock()
        waiting = 0
        countLock.unlock()
        player.stop()
    }

    func play(_ buffer: AVAudioPCMBuffer, speech id: Int) {
        lock.lock()
        defer { lock.unlock() }
        // `stop` bumps `current`; a reply started after it carries the new
        // number, so only buffers of a stopped reply fall behind.
        if id > current { current = id }
        guard id == current, let converted = convert(buffer) else { return }
        countLock.lock()
        waiting += 1
        countLock.unlock()
        // Counted down once it has actually been heard, not when the
        // player has merely taken it.
        player.scheduleBuffer(
            converted, at: nil, options: [], completionCallbackType: .dataPlayedBack
        ) { [weak self] _ in
            guard let self else { return }
            self.countLock.lock()
            if self.waiting > 0 { self.waiting -= 1 }
            self.countLock.unlock()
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
        let given = Given()
        var error: NSError?
        let status = converter.convert(to: out, error: &error) { _, inputStatus in
            if given.done {
                inputStatus.pointee = .noDataNow
                return nil
            }
            given.done = true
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

/// Whether the converter has had its one input buffer (a class, so the
/// converter's input block doesn't capture a mutable local).
private final class Given: @unchecked Sendable {
    var done = false
}

/// A weak reference to PhoneVoice that audio and Speech threads can hold and
/// hand to the main actor (a captured `weak var` can't cross that boundary
/// under Swift 6). PhoneVoice itself is only touched on the main actor.
private final class WeakVoice: @unchecked Sendable {
    weak var voice: PhoneVoice?
    init(_ voice: PhoneVoice) { self.voice = voice }
}
