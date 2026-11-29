#if os(iOS)
@preconcurrency import SoundscapeFFI
@preconcurrency import ForgeKit
@preconcurrency import AVFoundation
import UIKit
import Observation

private let log = ForgeLog("Stretch")

/// Plays a song stretched up to 10,000 times into ambient sound
/// (docs/stretch.md). Rust's `Stretcher` does the stretching, a block at a
/// time, since a song at 1000× lasts days; this decodes the song for it,
/// keeps a second or so of its blocks queued on an `AVAudioPlayerNode`,
/// and shows it on the lock screen.
///
/// Music and live radio step aside while it plays; either starting again
/// stops it (ListenView).
@Observable
@MainActor
final class StretchPlayer {
    enum Phase: Equatable {
        case idle
        /// Fetching or decoding the start of the song.
        case preparing
        case playing
        case paused
        /// Played through (not looping).
        case ended
    }

    private(set) var phase: Phase = .idle
    /// The song being stretched.
    private(set) var song: TakePlayer.Loaded?
    /// How it is stretched; changing it changes the sound within a second.
    var settings = defaultStretchSettings() {
        didSet { feed?.stretcher.setSettings(settings: settings) }
    }
    /// Where the stretch is in the original song, in seconds.
    private(set) var songPosition: Double = 0
    /// How long the original song is, as far as it has been decoded.
    private(set) var songLength: Double = 0
    /// How long this stretch has been playing, in seconds.
    private(set) var listened: Double = 0
    /// How loud each frequency band is now, lowest first, for the
    /// Experience's visuals; empty when nothing is stretching.
    private(set) var bandLevels: [Float] = []
    /// Set when the song couldn't be fetched, decoded or played.
    var failure: String?

    var isActive: Bool { phase != .idle }
    var isPlaying: Bool { phase == .playing }

    @ObservationIgnored private var feed: StretchFeed?
    /// The copy fetched for this stretch, removed when it ends.
    @ObservationIgnored private var fetched: URL?
    /// The music player set aside, to show on the lock screen again.
    @ObservationIgnored private weak var music: TakePlayer?
    @ObservationIgnored private var engine: AVAudioEngine?
    @ObservationIgnored private var start = 0
    @ObservationIgnored private var observers: [NSObjectProtocol] = []
    @ObservationIgnored private var artwork: UIImage?
    @ObservationIgnored private var artworkTask: Task<Void, Never>?
    @ObservationIgnored private var lastLockScreen = Date.distantPast
    @ObservationIgnored private lazy var nowPlaying = ForgeNowPlaying(
        isPlaying: { [weak self] in self?.isPlaying == true },
        pause: { [weak self] in self?.pause() },
        play: { [weak self] in self?.resume() }
    )

    /// Stretches `song` from its beginning: the music and live radio step
    /// aside, the song is fetched (when it isn't on the phone) and decoded,
    /// and playing starts as soon as its first seconds are in.
    func play(_ song: TakePlayer.Loaded, music: TakePlayer, live: LivePlayer) async {
        stop()
        start += 1
        let number = start
        live.stop()
        music.stepAside()
        self.music = music
        self.song = song
        phase = .preparing
        failure = nil
        songPosition = 0
        songLength = 0
        listened = 0
        loadArtwork(song.artworkUrl)
        do {
            let file = try await StretchSource.localFile(for: song.audioUrl)
            guard number == start else {
                StretchSource.discard(file)
                return
            }
            if !(URL(string: song.audioUrl)?.isFileURL ?? false) { fetched = file }
            let reading = try AVAudioFile(forReading: file)
            let format = reading.processingFormat
            let channels = min(Int(format.channelCount), 2)
            let stretcher = Stretcher(
                sampleRate: UInt32(format.sampleRate),
                channels: UInt32(channels),
                settings: settings
            )
            try ForgeAudioSession.activate(.music)
            let engine = AVAudioEngine()
            let node = AVAudioPlayerNode()
            guard let output = AVAudioFormat(
                standardFormatWithSampleRate: format.sampleRate,
                channels: AVAudioChannelCount(channels)
            ) else { throw StretchSource.Problem.unreadable }
            engine.attach(node)
            engine.connect(node, to: engine.mainMixerNode, format: output)
            try engine.start()
            let feed = StretchFeed(stretcher: stretcher, node: node, format: output) { [weak self] news in
                Task { @MainActor in self?.hear(news, from: number) }
            }
            self.engine = engine
            self.feed = feed
            watch(engine)
            StretchSource.decode(file, into: stretcher, channels: channels) { [weak self] problem in
                Task { @MainActor in
                    guard let self, number == self.start else { return }
                    if let problem { self.fail(problem) }
                }
            }
            node.play()
            feed.fill()
            phase = .playing
            setUpCommands()
            updateLockScreen()
        } catch {
            guard number == start else { return }
            fail(StretchSource.message(error))
        }
    }

    func toggle() {
        isPlaying ? pause() : resume()
    }

    func pause() {
        guard phase == .playing, let feed else { return }
        feed.pause()
        phase = .paused
        updateLockScreen()
    }

    func resume() {
        guard let feed, let engine else { return }
        switch phase {
        case .paused:
            do {
                try ForgeAudioSession.activate(.music)
                if !engine.isRunning { try engine.start() }
            } catch {
                fail(StretchSource.message(error))
                return
            }
            feed.resume()
            phase = .playing
        case .ended:
            // seek refreshes the lock screen itself when it restarts.
            seek(to: 0)
            return
        default:
            return
        }
        updateLockScreen()
    }

    /// Moves to `seconds` into the original song.
    func seek(to seconds: Double) {
        guard let feed, let engine else { return }
        songPosition = seconds
        // After the end it plays again: start the engine first, since the
        // feed won't play a node whose engine is stopped.
        if phase == .ended, !engine.isRunning {
            do {
                try engine.start()
            } catch {
                fail(StretchSource.message(error))
                return
            }
        }
        // A seek while paused stays paused.
        feed.restart(at: seconds, playing: phase != .paused && phase != .preparing)
        if phase == .ended {
            phase = .playing
            updateLockScreen()
        }
    }

    /// Ends the stretch. With `handBack`, the music, paused where it was,
    /// goes back on the lock screen; without, whatever started playing
    /// puts itself there.
    func stop(handBack: Bool = true) {
        guard phase != .idle else { return }
        start += 1
        feed?.end()
        feed = nil
        engine?.stop()
        engine = nil
        for observer in observers { NotificationCenter.default.removeObserver(observer) }
        observers = []
        phase = .idle
        song = nil
        bandLevels = []
        artworkTask?.cancel()
        artwork = nil
        nowPlaying.end()
        if let fetched { StretchSource.discard(fetched) }
        fetched = nil
        // After `end()`, which cleared the shared entry.
        if handBack { music?.showOnLockScreen() }
    }

    // MARK: Playing

    private func hear(_ news: StretchFeed.News, from number: Int) {
        guard number == start else { return }
        switch news {
        case .played(let frames, let position, let length, let levels):
            listened += frames
            bandLevels = levels
            songPosition = position
            songLength = length
            if Date().timeIntervalSince(lastLockScreen) > 5 { updateLockScreen() }
        case .ended:
            phase = .ended
            updateLockScreen()
        }
    }

    private func fail(_ message: String) {
        log.error("stretch failed")
        let song = self.song
        stop()
        phase = .idle
        self.song = song
        failure = message
    }

    /// Calls, Siri, alarms and unplugged headphones follow the system's
    /// rules through `nowPlaying`. A change of output (a new route, a
    /// reset) stops the engine: that pauses, and Play starts it again.
    private func watch(_ engine: AVAudioEngine) {
        let centre = NotificationCenter.default
        observers.append(centre.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.pause() }
        })
    }

    // MARK: Lock screen

    private func setUpCommands() {
        guard !nowPlaying.hasCommands else { return }
        nowPlaying.commands(.init(
            play: { [weak self] in self?.resume() },
            pause: { [weak self] in self?.pause() },
            toggle: { [weak self] in self?.toggle() }
        ))
    }

    private func updateLockScreen() {
        guard let song else { return }
        lastLockScreen = Date()
        let label = stretchFactors().first { $0.factor == settings.factor }?.label
            ?? "\(Int(settings.factor))×"
        nowPlaying.update(.init(
            title: song.song,
            artist: "Stretched \(label)" + (song.artist.map { " · \($0)" } ?? ""),
            album: "Stretch",
            artwork: artwork,
            playing: isPlaying,
            isLive: true
        ))
    }

    private func loadArtwork(_ url: String?) {
        artworkTask?.cancel()
        artwork = nil
        guard let url, let address = URL(string: url) else { return }
        artworkTask = Task { [weak self] in
            let picture = await ForgeImages.thumbnail(from: address, maxPixels: 512)
            guard let picture, !Task.isCancelled, let self else { return }
            self.artwork = UIImage(cgImage: picture)
            self.updateLockScreen()
        }
    }
}

/// Keeps blocks from the stretcher queued on the player node, on its own
/// queue, so rendering never holds up the screen.
final class StretchFeed: @unchecked Sendable {
    enum News: Sendable {
        /// A block finished playing: its length in seconds, where the
        /// stretch is in the song and how long the song is.
        /// The last value is the band levels (Rust's `band_levels`) of
        /// the block playing now, for the visuals.
        case played(Double, Double, Double, [Float])
        case ended
    }

    /// About a second and a half of sound queued ahead.
    static let ahead = 8
    let stretcher: Stretcher
    let node: AVAudioPlayerNode
    private let format: AVAudioFormat
    private let queue = DispatchQueue(label: "soundscape.stretch", qos: .userInitiated)
    private let tell: @Sendable (News) -> Void
    // Only touched on `queue`.
    private var queued = 0
    /// Band levels of the blocks queued, the one playing first.
    private var levels: [[Float]] = []
    private var round = 0
    private var finished = false
    private var retrying = false
    /// Set by `end()`: the engine may already be stopped, so nothing
    /// queued after it may play the node.
    private var ended = false

    init(stretcher: Stretcher, node: AVAudioPlayerNode, format: AVAudioFormat,
         tell: @escaping @Sendable (News) -> Void) {
        self.stretcher = stretcher
        self.node = node
        self.format = format
        self.tell = tell
    }

    func fill() {
        queue.async { self.topUp() }
    }

    /// Drops what is queued and carries on from `seconds` into the song,
    /// playing only if `playing`. Pause, resume and seek all run on the
    /// feed's queue, in the order they were asked.
    func restart(at seconds: Double, playing: Bool) {
        queue.async {
            guard !self.ended else { return }
            self.round += 1
            self.node.stop()
            self.queued = 0
            self.levels = []
            self.finished = false
            self.stretcher.seek(songSeconds: seconds)
            self.topUp()
            if playing { self.play() }
        }
    }

    func pause() {
        queue.async { self.node.pause() }
    }

    func resume() {
        queue.async {
            guard !self.ended else { return }
            self.play()
            self.topUp()
        }
    }

    func end() {
        queue.async {
            self.round += 1
            self.finished = true
            self.ended = true
            self.node.stop()
        }
    }

    /// Plays the node unless the stretch has ended or the engine has
    /// stopped: `AVAudioPlayerNode.play()` on a stopped engine traps.
    private func play() {
        guard !ended, node.engine?.isRunning == true else { return }
        node.play()
    }

    private func topUp() {
        while queued < Self.ahead && !finished {
            let block = stretcher.nextBlock()
            switch block.state {
            case .playing:
                guard let buffer = buffer(block.samples) else { return }
                let round = self.round
                let seconds = Double(buffer.frameLength) / format.sampleRate
                let position = block.songSeconds
                levels.append(block.bandLevels)
                queued += 1
                node.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { [weak self] _ in
                    guard let self else { return }
                    self.queue.async {
                        guard round == self.round else { return }
                        self.queued -= 1
                        if !self.levels.isEmpty { self.levels.removeFirst() }
                        self.tell(.played(seconds, position, self.stretcher.songSeconds(),
                                          self.levels.first ?? []))
                        if self.finished && self.queued == 0 { self.tell(.ended) }
                        self.topUp()
                    }
                }
            case .waiting:
                // The decoder hasn't got this far yet.
                guard !retrying else { return }
                retrying = true
                queue.asyncAfter(deadline: .now() + 0.2) {
                    self.retrying = false
                    self.topUp()
                }
                return
            case .ended:
                finished = true
                if queued == 0 { tell(.ended) }
                return
            }
        }
    }

    private func buffer(_ samples: [Float]) -> AVAudioPCMBuffer? {
        let channels = Int(format.channelCount)
        let frames = samples.count / channels
        guard frames > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
              let data = buffer.floatChannelData
        else { return nil }
        buffer.frameLength = AVAudioFrameCount(frames)
        samples.withUnsafeBufferPointer { source in
            for channel in 0..<channels {
                let out = data[channel]
                var i = channel
                for frame in 0..<frames {
                    out[frame] = source[i]
                    i += channels
                }
            }
        }
        return buffer
    }
}

/// Where a stretch's audio comes from: the song's file on the phone, or a
/// copy fetched once into the caches folder.
enum StretchSource {
    enum Problem: Error {
        case unreadable
        case notFetched
    }

    /// Frames decoded at a time.
    static let chunk: AVAudioFrameCount = 65_536

    /// Where fetched songs wait while they are stretched.
    static var folder: URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Stretch", isDirectory: true)
    }

    /// Removes a fetched copy (never a file of the library's own).
    static func discard(_ file: URL) {
        guard file.deletingLastPathComponent().standardizedFileURL == folder.standardizedFileURL else { return }
        do {
            try FileManager.default.removeItem(at: file)
        } catch {
            log.warn("a fetched song for stretching couldn't be removed")
        }
    }

    static func localFile(for audioUrl: String) async throws -> URL {
        guard let url = URL(string: audioUrl) else { throw Problem.unreadable }
        if url.isFileURL { return url }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let (download, response) = try await URLSession.shared.download(from: url)
        if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            throw Problem.notFetched
        }
        let ext = [url.pathExtension, (response.suggestedFilename as NSString?)?.pathExtension ?? ""]
            .first { !$0.isEmpty } ?? extensionFor(response.mimeType)
        // Its own name, so a fetch that finishes after being given up
        // never takes the place of the next one.
        let file = folder.appendingPathComponent(UUID().uuidString).appendingPathExtension(ext)
        try FileManager.default.moveItem(at: download, to: file)
        return file
    }

    private static func extensionFor(_ mime: String?) -> String {
        switch mime {
        case "audio/mp4", "audio/x-m4a", "audio/aac": "m4a"
        case "audio/wav", "audio/x-wav": "wav"
        case "audio/flac", "audio/x-flac": "flac"
        case "audio/ogg": "ogg"
        default: "mp3"
        }
    }

    /// Decodes `file` into the stretcher in the background, a chunk at a
    /// time, so playing starts after the first chunk. `done` gets a
    /// message when nothing could be decoded.
    static func decode(_ file: URL, into stretcher: Stretcher, channels: Int,
                       done: @escaping @Sendable (String?) -> Void) {
        DispatchQueue.global(qos: .userInitiated).async {
            defer { stretcher.finishInput() }
            do {
                let reading = try AVAudioFile(forReading: file)
                let format = reading.processingFormat
                guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: chunk) else {
                    done("The song couldn't be read.")
                    return
                }
                var total = 0
                while reading.framePosition < reading.length {
                    try reading.read(into: buffer, frameCount: chunk)
                    let frames = Int(buffer.frameLength)
                    guard frames > 0, let data = buffer.floatChannelData else { break }
                    var samples = [Float](repeating: 0, count: frames * channels)
                    for channel in 0..<channels {
                        let source = data[min(channel, Int(format.channelCount) - 1)]
                        var i = channel
                        for frame in 0..<frames {
                            samples[i] = source[frame]
                            i += channels
                        }
                    }
                    stretcher.append(samples: samples)
                    total += frames
                }
                done(total == 0 ? "The song has no sound to stretch." : nil)
            } catch {
                done("The song couldn't be read.")
            }
        }
    }

    static func message(_ error: Error) -> String {
        switch error {
        case Problem.notFetched, is URLError:
            "The song couldn't be fetched. Check the connection, or download it first."
        default:
            "The song couldn't be read for stretching."
        }
    }
}
#endif
