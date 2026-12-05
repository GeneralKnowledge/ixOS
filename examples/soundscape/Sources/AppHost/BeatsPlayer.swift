#if os(iOS)
@preconcurrency import SoundscapeFFI
@preconcurrency import ForgeKit
@preconcurrency import AVFoundation
import Observation

/// Plays binaural beats (Rust's `BeatGenerator`, docs/stretch.md "Beats")
/// on its own audio engine, so they go on alone, under a stretch or under
/// a song. Starting fades in; stopping fades out, then the engine stops.
@Observable
@MainActor
final class BeatsPlayer {
    private(set) var isOn = false
    /// What the beats sound like; changes glide.
    var settings = defaultBeatSettings() {
        didSet { feed?.tones.setSettings(settings: settings) }
    }
    var failure: String?

    @ObservationIgnored private var feed: BeatsFeed?
    @ObservationIgnored private var engine: AVAudioEngine?

    func toggle() {
        isOn ? stop() : start()
    }

    func start() {
        if let feed {
            // Still fading out: fade back in.
            feed.tones.setOn(on: true)
            feed.fill()
            isOn = true
            return
        }
        do {
            try ForgeAudioSession.activate(.music)
            let engine = AVAudioEngine()
            let node = AVAudioPlayerNode()
            let rate = engine.outputNode.outputFormat(forBus: 0).sampleRate
            guard let format = AVAudioFormat(standardFormatWithSampleRate: rate > 0 ? rate : 48_000, channels: 2)
            else { return }
            engine.attach(node)
            engine.connect(node, to: engine.mainMixerNode, format: format)
            SoundTap.beats.listen(to: engine)
            try engine.start()
            let tones = BeatGenerator(sampleRate: UInt32(format.sampleRate), settings: settings)
            let feed = BeatsFeed(tones: tones, node: node, format: format) { [weak self] in
                Task { @MainActor in self?.faded() }
            }
            node.play()
            feed.fill()
            self.engine = engine
            self.feed = feed
            isOn = true
            failure = nil
        } catch {
            failure = "Beats couldn't start."
        }
    }

    /// Fades out; the engine stops once it is silent.
    func stop() {
        feed?.tones.setOn(on: false)
        isOn = false
    }

    private func faded() {
        guard !isOn else { return }
        feed?.end()
        feed = nil
        engine?.mainMixerNode.removeTap(onBus: 0)
        engine?.stop()
        engine = nil
    }
}

/// Keeps a few blocks of tone queued on the node, on its own queue.
final class BeatsFeed: @unchecked Sendable {
    static let ahead = 6
    static let frames: UInt32 = 4096
    let tones: BeatGenerator
    let node: AVAudioPlayerNode
    private let format: AVAudioFormat
    private let queue = DispatchQueue(label: "soundscape.beats", qos: .userInitiated)
    private let silent: @Sendable () -> Void
    // Only touched on `queue`.
    private var queued = 0
    private var ended = false

    init(tones: BeatGenerator, node: AVAudioPlayerNode, format: AVAudioFormat,
         silent: @escaping @Sendable () -> Void) {
        self.tones = tones
        self.node = node
        self.format = format
        self.silent = silent
    }

    func fill() {
        queue.async { self.topUp() }
    }

    func end() {
        queue.async {
            self.ended = true
            self.node.stop()
        }
    }

    private func topUp() {
        while queued < Self.ahead && !ended {
            if tones.isSilent() {
                silent()
                return
            }
            let samples = tones.nextBlock(frames: Self.frames)
            let frames = samples.count / 2
            guard frames > 0,
                  let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
                  let data = buffer.floatChannelData
            else { return }
            buffer.frameLength = AVAudioFrameCount(frames)
            for frame in 0..<frames {
                data[0][frame] = samples[frame * 2]
                data[1][frame] = samples[frame * 2 + 1]
            }
            queued += 1
            node.scheduleBuffer(buffer, completionCallbackType: .dataConsumed) { [weak self] _ in
                guard let self else { return }
                self.queue.async {
                    self.queued -= 1
                    self.topUp()
                }
            }
        }
    }
}
#endif
