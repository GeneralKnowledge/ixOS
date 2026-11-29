#if os(iOS)
@preconcurrency import SoundscapeFFI
import SwiftUI
import UIKit

/// The Experience (docs/stretch.md): full-screen visuals drawn live and
/// moved by the sound. Whatever is playing (a stretch, a song, Beats) is
/// heard by Rust's `SoundAnalyser` (SoundListening.swift): each frequency
/// band drives its own part of the picture, bass at the centre and highs
/// at the edge, and the picture pulses with the music's beat, or with
/// Beats when they're on. Tap to show the scenes and Close; the screen
/// stays awake.
///
/// Gentle on the eyes by design: the picture's pulse never goes faster
/// than twice a second (well under the three flashes a second that WCAG
/// 2.3.1 sets), and with Dim Flashing Lights on, brightness changes are
/// slowed further and the pulse drops to a slow breath. Reduce Motion
/// slows the picture and draws it 15 times a second; with nothing playing
/// it draws 10 times a second (iOS stops drawing it in the background).
///
/// Flow is the first GPU world (docs/visual-engine.md): Metal, touch to
/// swirl it, and Rust's `VisualGovernor` choosing frame rate and resolution
/// as the phone warms. If its shader can't be built, Spiral is drawn.
struct ExperienceView: View {
    @Environment(StretchPlayer.self) private var stretch
    @Environment(BeatsPlayer.self) private var beats
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityDimFlashingLights) private var dimFlashingLights
    @AppStorage("soundscape.experience.scene") private var scene: ExperienceScene = .spiral
    @State private var showingControls = true
    @State private var listener = SoundListener()
    /// Levels eased towards the latest, so the picture glides.
    @State private var smooth = SmoothLevels()
    @State private var smoothSignals = SmoothLevels()
    @State private var worldTouch = WorldTouch()
    @State private var worldStats = WorldStats()
    @AppStorage("soundscape.experience.performance") private var showingPerformance = false

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            Group {
                if scene.usesMetal && worldStats.failure == nil {
                    world
                } else {
                    canvas
                }
            }
            .ignoresSafeArea()
            .accessibilityElement()
            .accessibilityLabel("\(scene.title) visuals")
            .accessibilityAddTraits(.isImage)
            if showingControls { controls }
        }
        .contentShape(Rectangle())
        .onTapGesture { withAnimation(.easeInOut(duration: 0.25)) { showingControls.toggle() } }
        .accessibilityAction(.escape) { dismiss() }
        .statusBarHidden(!showingControls)
        .persistentSystemOverlays(showingControls ? .automatic : .hidden)
        .onAppear {
            UIApplication.shared.isIdleTimerDisabled = true
            listener.start()
        }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            listener.stop()
        }
    }

    private var canvas: some View {
        TimelineView(.animation(minimumInterval: 1.0 / framesPerSecond)) { timeline in
            let t = timeline.date.timeIntervalSinceReferenceDate
            let time = reduceMotion ? t * 0.2 : t
            let heard = listener.isHearing ? listener.features(at: timeline.date) : nil
            // With nothing heard, the bands drift on their own; both go
            // through the same easing, so the change between them is gentle.
            let targets = heard?.bands ?? Mood.drift(at: time, count: 8)
            let levels = smooth.ease(targets, at: t, maxChangePerSecond: dimFlashingLights ? 0.4 : 2.5)
            Canvas { context, size in
                let mood = Mood(
                    time: time,
                    levels: levels,
                    pulse: Self.pulse(at: t, beatHz: beats.isOn ? beats.settings.beatHz : nil,
                                      heard: heard, calm: dimFlashingLights)
                )
                scene.draw(in: &context, size: size, mood: mood)
            }
        }
    }

    /// The Metal world; a finger swirls it.
    private var world: some View {
        GeometryReader { geometry in
            MetalWorldView(sample: worldSample, touch: worldTouch, stats: worldStats)
                .contentShape(Rectangle())
                .simultaneousGesture(
                    DragGesture(minimumDistance: 8)
                        .onChanged { drag in
                            worldTouch.point = CGPoint(
                                x: drag.location.x / max(geometry.size.width, 1),
                                y: drag.location.y / max(geometry.size.height, 1))
                            worldTouch.isDown = true
                        }
                        .onEnded { _ in worldTouch.isDown = false }
                )
        }
    }

    /// What the world reads each frame: the sound's features from Rust,
    /// eased (and slowed with Dim Flashing Lights), and the pulse. An onset
    /// lights the ridges for a moment.
    private var worldSample: @MainActor () -> WorldSample {
        let calm = dimFlashingLights
        let reduce = reduceMotion
        let stretch = stretch
        let beats = beats
        let listener = listener
        let smoothSignals = smoothSignals
        return {
            let now = Date()
            let t = now.timeIntervalSinceReferenceDate
            let heard = listener.isHearing ? listener.features(at: now) : nil
            let raw: [Double] = heard.map { [$0.bass, $0.mid, min($0.treble + 0.4 * $0.onset, 1), $0.energy] }
                ?? [0, 0, 0, 0]
            let eased = smoothSignals.ease(raw, at: t, maxChangePerSecond: calm ? 0.4 : 2.5)
            return WorldSample(
                bass: eased[0], mid: eased[1], treble: eased[2], energy: eased[3],
                pulse: Self.pulse(at: t, beatHz: beats.isOn ? beats.settings.beatHz : nil,
                                  heard: heard, calm: calm),
                calm: calm,
                reduceMotion: reduce,
                soundPlaying: stretch.isPlaying || beats.isOn || listener.isHearing
            )
        }
    }

    /// Fewer frames with Reduce Motion or nothing playing, to save power.
    private var framesPerSecond: Double {
        if reduceMotion { return 15 }
        return stretch.isPlaying || beats.isOn || listener.isHearing ? 30 : 10
    }

    /// 0...1: in time with Beats when they're on, else with the music's
    /// beat when the analyser hears a steady one (Rust has already slowed
    /// it to at most twice a second), else a slow breath. With Dim
    /// Flashing Lights, always the slow breath.
    static func pulse(at t: Double, beatHz: Double?, heard: SoundFeatures?, calm: Bool) -> Double {
        if !calm, beatHz == nil, let heard, heard.pulseHz > 0 {
            // 1 on the beat, easing down between beats.
            return 0.5 + 0.5 * cos(2 * .pi * heard.pulsePhase)
        }
        return pulse(at: t, beatHz: beatHz, calm: calm)
    }

    static func pulse(at t: Double, beatHz: Double?, calm: Bool) -> Double {
        var hz = 0.1
        if let beatHz, !calm { hz = visibleBeat(beatHz) }
        let depth = calm ? 0.3 : 1.0
        return 0.5 + 0.5 * depth * sin(2 * .pi * hz * t)
    }

    /// A beat the eye can follow and that never flickers: a fast beat is
    /// halved until it is at most 2 Hz, so the picture stays on every
    /// second, fourth or eighth beat (a 40 Hz beat drawn at 30 frames a
    /// second would otherwise alias into a flicker).
    static func visibleBeat(_ hz: Double) -> Double {
        var visible = max(hz, 0.05)
        while visible > 2 { visible /= 2 }
        return visible
    }

    private var controls: some View {
        VStack {
            HStack {
                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.body.weight(.semibold))
                        .frame(width: 44, height: 44)
                        .background(.ultraThinMaterial, in: Circle())
                }
                .accessibilityLabel("Close")
                .accessibilityIdentifier("experience.close")
                Spacer()
                if scene.usesMetal && worldStats.failure == nil {
                    Button {
                        showingPerformance.toggle()
                    } label: {
                        Image(systemName: "gauge.with.dots.needle.33percent")
                            .frame(width: 44, height: 44)
                            .background(.ultraThinMaterial, in: Circle())
                    }
                    .accessibilityLabel(showingPerformance ? "Hide Performance" : "Show Performance")
                    .accessibilityIdentifier("experience.performance")
                }
                if stretch.isActive {
                    Button {
                        stretch.toggle()
                    } label: {
                        Image(systemName: stretch.isPlaying ? "pause.fill" : "play.fill")
                            .frame(width: 44, height: 44)
                            .background(.ultraThinMaterial, in: Circle())
                    }
                    .accessibilityLabel(stretch.isPlaying ? "Pause" : "Play")
                    .accessibilityIdentifier("experience.playPause")
                }
            }
            if scene.usesMetal {
                if let failure = worldStats.failure {
                    Text(failure)
                        .font(.caption)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityIdentifier("experience.worldFailure")
                } else if showingPerformance {
                    Text(worldStats.summary)
                        .font(.caption.monospacedDigit())
                        .padding(8)
                        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 8))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityIdentifier("experience.performanceSummary")
                }
            }
            Spacer()
            Picker("Scene", selection: $scene) {
                ForEach(ExperienceScene.allCases, id: \.self) { scene in
                    Text(scene.title).tag(scene)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("experience.scene")
            Text(scene.usesMetal ? "Drag to swirl · tap to hide the controls" : "Tap anywhere to hide the controls")
                .font(.caption)
                .foregroundStyle(.white.opacity(0.6))
        }
        .padding()
        .foregroundStyle(.white)
        .environment(\.colorScheme, .dark)
    }
}

/// Levels eased over time. A class, so easing them while the picture is
/// drawn changes no view state.
final class SmoothLevels {
    private var values: [Double] = []
    private var last: Double = 0

    /// Eases each level (0...1) towards the latest, and never lets it move
    /// more than `maxChangePerSecond` a second, which caps how fast the
    /// picture can brighten or darken.
    func ease(_ targets: [Double], at t: Double, maxChangePerSecond: Double) -> [Double] {
        let elapsed = last == 0 ? 0 : min(max(t - last, 0), 0.25)
        // The first frame starts from nothing, so the picture fades in.
        let step = min(elapsed * 4, 1)
        last = t
        if values.count != targets.count { values = Array(repeating: 0, count: targets.count) }
        for i in targets.indices {
            let target = targets[i]
            let most = maxChangePerSecond * elapsed
            values[i] += min(max((target - values[i]) * step, -most), most)
        }
        return values
    }
}

/// What a scene draws from at one moment.
struct Mood {
    let time: Double
    /// Band levels 0...1, lowest band first; empty with nothing heard.
    let levels: [Double]
    /// 0...1, at the beat's speed.
    let pulse: Double

    /// Levels that drift on their own, for when nothing is heard.
    static func drift(at time: Double, count: Int) -> [Double] {
        (0..<count).map { drift(at: time, Double($0) / Double(max(count - 1, 1))) }
    }

    static func drift(at time: Double, _ fraction: Double) -> Double {
        0.35 + 0.15 * sin(time * 0.4 + fraction * 6)
    }

    /// The level at `fraction` of the way from the lowest band to the
    /// highest; a gentle drift when there are none.
    func level(_ fraction: Double) -> Double {
        guard !levels.isEmpty else { return Self.drift(at: time, fraction) }
        let at = min(max(fraction, 0), 1) * Double(levels.count - 1)
        let low = Int(at.rounded(.down))
        let high = min(low + 1, levels.count - 1)
        let part = at - Double(low)
        return levels[low] * (1 - part) + levels[high] * part
    }

    var overall: Double {
        levels.isEmpty ? level(0.5) : levels.reduce(0, +) / Double(levels.count)
    }
}

enum ExperienceScene: String, CaseIterable {
    case spiral, flower, mandala, tree, flow

    var title: String {
        switch self {
        case .spiral: "Spiral"
        case .flower: "Flower"
        case .mandala: "Mandala"
        case .tree: "Tree"
        case .flow: "Flow"
        }
    }

    /// Drawn by Metal (`MetalWorld.swift`) rather than Canvas.
    var usesMetal: Bool { self == .flow }

    func draw(in context: inout GraphicsContext, size: CGSize, mood: Mood) {
        context.blendMode = .plusLighter
        let centre = CGPoint(x: size.width / 2, y: size.height / 2)
        let radius = min(size.width, size.height) / 2
        switch self {
        case .spiral, .flow: Self.spiral(&context, centre, radius, mood)
        case .flower: Self.flower(&context, centre, radius, mood)
        case .mandala: Self.mandala(&context, centre, radius, mood)
        case .tree: Self.tree(&context, centre, radius, mood)
        }
    }

    private static func colour(_ hue: Double, _ brightness: Double, _ opacity: Double) -> Color {
        Color(hue: hue.truncatingRemainder(dividingBy: 1).magnitude,
              saturation: 0.75, brightness: brightness, opacity: opacity)
    }

    /// Sunflower seeds on the golden angle (Fibonacci phyllotaxis): the
    /// centre follows the bass, the rim the highs.
    private static func spiral(_ c: inout GraphicsContext, _ centre: CGPoint, _ radius: Double, _ mood: Mood) {
        let golden = Double.pi * (3 - sqrt(5))
        let count = 700
        let spin = mood.time * 0.05
        let spread = radius * 1.15 / sqrt(Double(count))
        for i in 0..<count {
            let fraction = Double(i) / Double(count)
            let level = mood.level(fraction)
            let angle = Double(i) * golden + spin
            let r = spread * sqrt(Double(i)) * (0.92 + 0.08 * mood.pulse)
            let point = CGPoint(x: centre.x + cos(angle) * r, y: centre.y + sin(angle) * r)
            let dot = 1.5 + 7 * level * (0.6 + 0.4 * fraction)
            let hue = fraction * 0.6 + mood.time * 0.02
            c.fill(Path(ellipseIn: CGRect(x: point.x - dot, y: point.y - dot, width: dot * 2, height: dot * 2)),
                   with: .color(colour(hue, 0.5 + 0.5 * level, 0.55 + 0.45 * level)))
        }
    }

    /// The Flower of Life (19 circles) with Metatron's Cube over it,
    /// turning slowly and swelling with the beat.
    private static func flower(_ c: inout GraphicsContext, _ centre: CGPoint, _ radius: Double, _ mood: Mood) {
        let r = radius * 0.28 * (0.95 + 0.07 * mood.pulse)
        let turn = mood.time * 0.03
        var centres: [CGPoint] = [centre]
        for ring in 1...2 {
            for side in 0..<6 {
                for step in 0..<ring {
                    let a = Double(side) * .pi / 3 + turn
                    let b = Double(side + 2) * .pi / 3 + turn
                    let x = centre.x + r * (Double(ring) * cos(a) + Double(step) * cos(b))
                    let y = centre.y + r * (Double(ring) * sin(a) + Double(step) * sin(b))
                    centres.append(CGPoint(x: x, y: y))
                }
            }
        }
        for (i, p) in centres.enumerated() {
            let fraction = Double(i) / Double(centres.count - 1)
            let level = mood.level(fraction)
            c.stroke(Path(ellipseIn: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2)),
                     with: .color(colour(0.55 + fraction * 0.3 + mood.time * 0.01, 0.9, 0.25 + 0.6 * level)),
                     lineWidth: 1 + 3 * level)
        }
        // Metatron's Cube: the centre, the inner six and the outer six
        // (two steps out), every one joined to every other.
        var points: [CGPoint] = [centre]
        for k in 0..<6 {
            let a = Double(k) * .pi / 3 + .pi / 6 - turn * 2
            points.append(CGPoint(x: centre.x + cos(a) * r * 1.732, y: centre.y + sin(a) * r * 1.732))
            points.append(CGPoint(x: centre.x + cos(a) * r * 3.464, y: centre.y + sin(a) * r * 3.464))
        }
        var lines = Path()
        for i in points.indices {
            for j in points.indices where j > i {
                lines.move(to: points[i])
                lines.addLine(to: points[j])
            }
        }
        c.stroke(lines, with: .color(colour(0.12 + mood.time * 0.015, 1, 0.12 + 0.4 * mood.level(0.9))),
                 lineWidth: 0.8)
    }

    /// A kaleidoscope: twelve-fold petals, one ring per band.
    private static func mandala(_ c: inout GraphicsContext, _ centre: CGPoint, _ radius: Double, _ mood: Mood) {
        let folds = 12
        let rings = max(mood.levels.count, 6)
        for ring in 0..<rings {
            let fraction = Double(ring) / Double(rings - 1)
            let level = mood.level(fraction)
            let distance = radius * (0.12 + 0.82 * fraction)
            let length = radius * (0.06 + 0.22 * level) * (0.9 + 0.2 * mood.pulse)
            let width = length * 0.45
            let twist = mood.time * (ring.isMultiple(of: 2) ? 0.04 : -0.04) * (1 + fraction)
            for k in 0..<folds {
                let angle = Double(k) / Double(folds) * 2 * .pi + twist
                var petal = c
                petal.translateBy(x: centre.x, y: centre.y)
                petal.rotate(by: .radians(angle))
                let rect = CGRect(x: distance - length / 2, y: -width / 2, width: length, height: width)
                petal.fill(Path(ellipseIn: rect),
                           with: .color(colour(fraction * 0.8 + mood.time * 0.02, 0.6 + 0.4 * level, 0.18 + 0.5 * level)))
                petal.stroke(Path(ellipseIn: rect), with: .color(.white.opacity(0.08 + 0.3 * level)), lineWidth: 0.6)
            }
        }
    }

    /// Five fractal trees round the centre, branching nine times; the
    /// branches sway with the bands they stand for.
    private static func tree(_ c: inout GraphicsContext, _ centre: CGPoint, _ radius: Double, _ mood: Mood) {
        let trunks = 5
        for t in 0..<trunks {
            let angle = Double(t) / Double(trunks) * 2 * .pi + mood.time * 0.03
            var path = Path()
            branch(&path, from: centre, angle: angle, length: radius * 0.32 * (0.92 + 0.1 * mood.pulse),
                   depth: 0, mood: mood)
            c.stroke(path, with: .color(colour(Double(t) / Double(trunks) + mood.time * 0.02, 0.95,
                                                0.35 + 0.5 * mood.overall)),
                     lineWidth: 1.2)
        }
    }

    private static func branch(_ path: inout Path, from start: CGPoint, angle: Double, length: Double,
                               depth: Int, mood: Mood) {
        let end = CGPoint(x: start.x + cos(angle) * length, y: start.y + sin(angle) * length)
        path.move(to: start)
        path.addLine(to: end)
        guard depth < 8, length > 2 else { return }
        let level = mood.level(Double(depth) / 8)
        let spread = 0.35 + 0.45 * level + 0.08 * sin(mood.time * 0.5 + Double(depth))
        let shrink = 0.68 + 0.06 * level
        branch(&path, from: end, angle: angle - spread, length: length * shrink, depth: depth + 1, mood: mood)
        branch(&path, from: end, angle: angle + spread, length: length * shrink, depth: depth + 1, mood: mood)
    }
}
#endif
