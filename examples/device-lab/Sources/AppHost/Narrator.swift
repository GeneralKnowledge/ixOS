import AVFoundation

/// Says Think It Through's steps aloud: one sentence at a time, queued, in
/// the phone's own voice. It mixes with other audio and ducks it, so music
/// or a podcast only gets quieter. Stopping clears the queue.
@MainActor
final class Narrator {
    static let shared = Narrator()
    private let synthesizer = AVSpeechSynthesizer()

    func say(_ text: String) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        #if os(iOS)
        try? AVAudioSession.sharedInstance().setCategory(
            .playback, mode: .spokenAudio, options: [.duckOthers, .mixWithOthers])
        try? AVAudioSession.sharedInstance().setActive(true)
        #endif
        let utterance = AVSpeechUtterance(string: text)
        utterance.rate = AVSpeechUtteranceDefaultSpeechRate
        utterance.voice = AVSpeechSynthesisVoice(language: AVSpeechSynthesisVoice.currentLanguageCode())
        synthesizer.speak(utterance)
    }

    func quiet() {
        synthesizer.stopSpeaking(at: .immediate)
    }
}
