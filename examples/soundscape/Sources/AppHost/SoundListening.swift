#if os(iOS)
@preconcurrency import SoundscapeFFI
@preconcurrency import AVFoundation
@preconcurrency import MediaToolbox
import Foundation
import Observation
import os

/// How the visuals hear what is playing (docs/visual-engine.md, "Signal
/// layer"). Each source copies what it plays into a `SoundTap`: a stretch
/// and Beats from their engines' mixers, songs and takes from a processing
/// tap on each `AVPlayerItem`. While an Experience is open, a
/// `SoundListener` drains the taps about 40 times a second into Rust's
/// `SoundAnalyser`, which turns the sound into features (bands, energy,
/// onsets, tempo and beat phase). Nothing crosses into Rust from an audio
/// thread, and nothing is copied while no Experience is open.
///
/// Live radio streams (HLS) don't give AVPlayer's tap their samples, so
/// the visuals drift on their own there.
final class SoundTap: @unchecked Sendable {
    /// A stretch's engine.
    static let stretch = SoundTap(priority: 1)
    /// Beats' engine: heard only when nothing else is playing, since Beats
    /// under music is a steady tone that would hide the music's beat.
    static let beats = SoundTap(priority: 0)

    /// About a second of mono sound at 48 kHz; older sound is dropped.
    static let capacity = 48_000

    let priority: Int

    private struct State {
        var ring = [Float](repeating: 0, count: SoundTap.capacity)
        var start = 0
        var count = 0
        var sampleRate: Double = 0
        /// Whether the samples are 32-bit floats (all the taps here ask
        /// for them; anything else is skipped).
        var isFloat = true
    }

    private let state = OSAllocatedUnfairLock(uncheckedState: State())

    init(priority: Int) {
        self.priority = priority
        SoundTaps.register(self)
    }

    /// Copies what `engine`'s mixer plays. The tap block runs off the
    /// audio thread.
    func listen(to engine: AVAudioEngine) {
        let mixer = engine.mainMixerNode
        mixer.removeTap(onBus: 0)
        mixer.installTap(onBus: 0, bufferSize: 2048, format: nil) { [self] buffer, _ in
            setFormat(sampleRate: buffer.format.sampleRate,
                      isFloat: buffer.format.commonFormat == .pcmFormatFloat32)
            write(UnsafeMutableAudioBufferListPointer(buffer.mutableAudioBufferList),
                  frames: Int(buffer.frameLength))
        }
    }

    func setFormat(sampleRate: Double, isFloat: Bool) {
        state.withLock { s in
            guard s.sampleRate != sampleRate || s.isFloat != isFloat else { return }
            s.sampleRate = sampleRate
            s.isFloat = isFloat
            s.start = 0
            s.count = 0
        }
    }

    /// Adds `frames` frames, every channel averaged into one. Allocates
    /// nothing, so it is safe on an audio thread.
    func write(_ buffers: UnsafeMutableAudioBufferListPointer, frames: Int) {
        guard frames > 0, SoundTaps.isListening else { return }
        state.withLock { s in
            guard s.isFloat, s.sampleRate > 0 else { return }
            var channels = 0
            var usable = frames
            for buffer in buffers where buffer.mData != nil && buffer.mNumberChannels > 0 {
                channels += Int(buffer.mNumberChannels)
                let fits = Int(buffer.mDataByteSize) / MemoryLayout<Float>.size / Int(buffer.mNumberChannels)
                usable = min(usable, fits)
            }
            guard channels > 0, usable > 0 else { return }
            let scale = 1 / Float(channels)
            let capacity = SoundTap.capacity
            for frame in 0..<usable {
                var sum: Float = 0
                for buffer in buffers {
                    guard let data = buffer.mData, buffer.mNumberChannels > 0 else { continue }
                    let width = Int(buffer.mNumberChannels)
                    let floats = data.assumingMemoryBound(to: Float.self)
                    for channel in 0..<width { sum += floats[frame * width + channel] }
                }
                let at = (s.start + s.count) % capacity
                s.ring[at] = sum * scale
                if s.count < capacity {
                    s.count += 1
                } else {
                    s.start = (s.start + 1) % capacity
                }
            }
        }
    }

    /// Takes everything written since the last call.
    func drain() -> (samples: [Float], sampleRate: Double) {
        state.withLock { s in
            var out = [Float]()
            out.reserveCapacity(s.count)
            for i in 0..<s.count { out.append(s.ring[(s.start + i) % SoundTap.capacity]) }
            s.start = 0
            s.count = 0
            return (out, s.sampleRate)
        }
    }

    func clear() {
        state.withLock { s in
            s.start = 0
            s.count = 0
        }
    }
}

/// Every tap there is, and whether anyone is listening.
enum SoundTaps {
    private struct Entry {
        weak var tap: SoundTap?
    }

    private struct Registry {
        var entries: [Entry] = []
        var listeners = 0
    }

    private static let registry = OSAllocatedUnfairLock(uncheckedState: Registry())

    static var isListening: Bool { registry.withLock { $0.listeners > 0 } }

    static func register(_ tap: SoundTap) {
        registry.withLock { r in
            r.entries.removeAll { $0.tap == nil }
            r.entries.append(Entry(tap: tap))
        }
    }

    static func addListener() {
        registry.withLock { $0.listeners += 1 }
    }

    static func removeListener() {
        let taps = registry.withLock { r -> [SoundTap] in
            r.listeners = max(r.listeners - 1, 0)
            return r.listeners == 0 ? r.entries.compactMap(\.tap) : []
        }
        for tap in taps { tap.clear() }
    }

    /// What one tap played since the last drain.
    struct Heard: Sendable {
        let source: ObjectIdentifier
        let priority: Int
        let samples: [Float]
        let sampleRate: Double
    }

    /// Everything every tap played since the last call.
    static func takeAll() -> [Heard] {
        let taps = registry.withLock { $0.entries.compactMap(\.tap) }
        return taps.compactMap { tap in
            let heard = tap.drain()
            guard !heard.samples.isEmpty, heard.sampleRate > 0 else { return nil }
            return Heard(source: ObjectIdentifier(tap), priority: tap.priority,
                         samples: heard.samples, sampleRate: heard.sampleRate)
        }
    }
}

/// Which tap the analyser follows. Taps deliver a buffer every 40 ms or
/// so, not on every drain, so it stays with one source through the gaps
/// between its buffers and through a crossfade, and moves on only when a
/// more important source plays or this one has been quiet for half a
/// second. The rest is dropped.
struct SourceChoice: Sendable {
    private var source: ObjectIdentifier?
    private var priority = Int.min
    private var lastSeen = Date.distantPast

    /// What to analyse from this drain, if anything, and whether it comes
    /// from a different source than before.
    mutating func pick(_ heard: [SoundTaps.Heard], at now: Date) -> (heard: SoundTaps.Heard, changed: Bool)? {
        let ranked = heard.sorted { ($0.priority, $0.samples.count) > ($1.priority, $1.samples.count) }
        let alive = source != nil && now.timeIntervalSince(lastSeen) < 0.5
        let choice: SoundTaps.Heard?
        if alive, let top = ranked.first, top.priority <= priority {
            // Nil while the current source is between buffers: wait for it.
            choice = heard.first { $0.source == source }
        } else {
            choice = ranked.first
        }
        guard let choice else { return nil }
        let changed = source != nil && source != choice.source
        source = choice.source
        priority = choice.priority
        lastSeen = now
        return (choice, changed)
    }
}

/// A processing tap on a song's `AVPlayerItem` that copies what it plays
/// into a `SoundTap` of its own; the tap lives as long as the item.
enum MusicTap {
    @MainActor
    static func attach(to item: AVPlayerItem) {
        let asset = item.asset
        Task { @MainActor [weak item] in
            guard let track = await firstAudioTrack(of: asset),
                  let item,
                  let mix = mix(for: track)
            else { return }
            item.audioMix = mix
        }
    }

    private nonisolated static func firstAudioTrack(of asset: AVAsset) async -> AVAssetTrack? {
        // A track that can't be read just goes unheard by the visuals.
        let tracks = try? await asset.loadTracks(withMediaType: .audio)
        return tracks?.first
    }

    private static func mix(for track: AVAssetTrack) -> AVAudioMix? {
        let tap = SoundTap(priority: 1)
        // Released by the tap's finalize callback, or below if it fails.
        let info = Unmanaged.passRetained(tap).toOpaque()
        var callbacks = MTAudioProcessingTapCallbacks(
            version: kMTAudioProcessingTapCallbacksVersion_0,
            clientInfo: info,
            init: { _, clientInfo, storage in
                storage.pointee = clientInfo
            },
            finalize: { tap in
                Unmanaged<SoundTap>.fromOpaque(MTAudioProcessingTapGetStorage(tap)).release()
            },
            prepare: { tap, _, format in
                let description = format.pointee
                Unmanaged<SoundTap>.fromOpaque(MTAudioProcessingTapGetStorage(tap))
                    .takeUnretainedValue()
                    .setFormat(sampleRate: description.mSampleRate,
                               isFloat: description.mFormatFlags & kAudioFormatFlagIsFloat != 0
                                   && description.mBitsPerChannel == 32)
            },
            unprepare: nil,
            process: { tap, frames, _, buffers, framesOut, flagsOut in
                let status = MTAudioProcessingTapGetSourceAudio(tap, frames, buffers, flagsOut, nil, framesOut)
                guard status == noErr else { return }
                Unmanaged<SoundTap>.fromOpaque(MTAudioProcessingTapGetStorage(tap))
                    .takeUnretainedValue()
                    .write(UnsafeMutableAudioBufferListPointer(buffers), frames: Int(framesOut.pointee))
            }
        )
        var made: MTAudioProcessingTap?
        let status = MTAudioProcessingTapCreate(
            kCFAllocatorDefault, &callbacks, kMTAudioProcessingTapCreationFlag_PostEffects, &made)
        guard status == noErr, let made else {
            Unmanaged<SoundTap>.fromOpaque(info).release()
            return nil
        }
        let parameters = AVMutableAudioMixInputParameters(track: track)
        parameters.audioTapProcessor = made
        let mix = AVMutableAudioMix()
        mix.inputParameters = [parameters]
        return mix
    }
}

/// Listens while an Experience is open: drains the taps into Rust's
/// analyser on a background queue, and answers what the sound is doing.
@Observable
@MainActor
final class SoundListener {
    /// Whether anything has been heard in the last half second.
    private(set) var isHearing = false

    @ObservationIgnored private let analyser = SoundAnalyser()
    @ObservationIgnored private let lastHeard = OSAllocatedUnfairLock<Date?>(initialState: nil)
    @ObservationIgnored private var timer: DispatchSourceTimer?

    func start() {
        guard timer == nil else { return }
        SoundTaps.addListener()
        let timer = DispatchSource.makeTimerSource(queue: DispatchQueue(label: "soundscape.listening", qos: .utility))
        timer.schedule(deadline: .now(), repeating: .milliseconds(25))
        timer.setEventHandler(handler: Self.drain(into: analyser, lastHeard: lastHeard) { [weak self] hearing in
            Task { @MainActor in
                if let self, self.isHearing != hearing { self.isHearing = hearing }
            }
        })
        timer.resume()
        self.timer = timer
    }

    /// One drain, on the listening queue (never on the main actor).
    private nonisolated static func drain(
        into analyser: SoundAnalyser,
        lastHeard: OSAllocatedUnfairLock<Date?>,
        hearing: @escaping @Sendable (Bool) -> Void
    ) -> @Sendable () -> Void {
        let told = OSAllocatedUnfairLock<Bool?>(initialState: nil)
        let choice = OSAllocatedUnfairLock(initialState: SourceChoice())
        return {
            let now = Date()
            let all = SoundTaps.takeAll()
            if let picked = choice.withLock({ $0.pick(all, at: now) }) {
                // A new source (the next song) starts afresh: none of the
                // last one's peaks or tempo.
                if picked.changed { analyser.reset() }
                analyser.push(samples: picked.heard.samples,
                              sampleRate: UInt32(picked.heard.sampleRate.rounded()))
                lastHeard.withLock { $0 = now }
            }
            let recent = lastHeard.withLock { $0.map { now.timeIntervalSince($0) < 0.5 } ?? false }
            let isHearing = recent && !analyser.features().silent
            // Only a change goes to the main actor.
            let changed = told.withLock { last in
                defer { last = isHearing }
                return last != isHearing
            }
            if changed { hearing(isHearing) }
        }
    }

    func stop() {
        guard let timer else { return }
        timer.cancel()
        self.timer = nil
        SoundTaps.removeListener()
        analyser.reset()
        lastHeard.withLock { $0 = nil }
        isHearing = false
    }

    /// The features now, with the pulse moved on to this moment (the
    /// analyser last heard the sound up to 25 ms ago).
    func features(at now: Date = Date()) -> SoundFeatures {
        var features = analyser.features()
        if features.pulseHz > 0, let heard = lastHeard.withLock({ $0 }) {
            let since = min(max(now.timeIntervalSince(heard), 0), 0.25)
            features.pulsePhase = (features.pulsePhase + since * features.pulseHz)
                .truncatingRemainder(dividingBy: 1)
        }
        return features
    }
}
#endif
