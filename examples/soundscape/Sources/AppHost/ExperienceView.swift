#if os(iOS)
@preconcurrency import SoundscapeFFI
import SwiftUI
import UIKit

/// The Experience (docs/stretch.md): full-screen visuals drawn live and
/// moved by the sound. With a stretch playing, each frequency band's level
/// (Rust's `band_levels`) drives its own part of the picture, bass at the
/// centre and highs at the edge; with Beats on, the picture breathes at
/// the beat. Tap to show the scenes and Close; the screen stays awake.
struct ExperienceView: View {
    @Environment(StretchPlayer.self) private var stretch
    @Environment(BeatsPlayer.self) private var beats
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @AppStorage("soundscape.experience.scene") private var scene: ExperienceScene = .spiral
    @State private var showingControls = true
    /// Levels eased towards the latest, so the picture glides.
    @State private var smooth = SmoothLevels()

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            TimelineView(.animation(minimumInterval: 1.0 / 30.0, paused: false)) { timeline in
                let t = timeline.date.timeIntervalSinceReferenceDate
                let levels = smooth.update(stretch.bandLevels, at: t)
                Canvas { context, size in
                    let mood = Mood(
                        time: reduceMotion ? t * 0.2 : t,
                        levels: levels,
                        pulse: pulse(at: t)
                    )
                    scene.draw(in: &context, size: size, mood: mood)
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
        .onAppear { UIApplication.shared.isIdleTimerDisabled = true }
        .onDisappear { UIApplication.shared.isIdleTimerDisabled = false }
    }

    /// 0...1 at the beat's speed with Beats on; a slow breath otherwise.
    private func pulse(at t: Double) -> Double {
        let hz = beats.isOn ? beats.settings.beatHz : 0.1
        return 0.5 + 0.5 * sin(2 * .pi * hz * t)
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
            Spacer()
            Picker("Scene", selection: $scene) {
                ForEach(ExperienceScene.allCases, id: \.self) { scene in
                    Text(scene.title).tag(scene)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("experience.scene")
            Text("Tap anywhere to hide the controls")
                .font(.caption)
                .foregroundStyle(.white.opacity(0.6))
        }
        .padding()
        .foregroundStyle(.white)
        .environment(\.colorScheme, .dark)
    }
}

/// Band levels eased over time, scaled so a quiet song still moves. A
/// class, so easing them while the picture is drawn changes no view state.
final class SmoothLevels {
    private var values: [Double] = []
    private var last: Double = 0

    func update(_ levels: [Float], at t: Double) -> [Double] {
        let step = last == 0 ? 1 : min(max((t - last) * 4, 0), 1)
        last = t
        if values.count != levels.count { values = Array(repeating: 0, count: levels.count) }
        for i in levels.indices {
            // Levels are RMS around 0.01-0.2; lift them into 0...1.
            let target = min(sqrt(Double(levels[i])) * 2.2, 1)
            values[i] += (target - values[i]) * step
        }
        return values
    }
}

/// What a scene draws from at one moment.
struct Mood {
    let time: Double
    /// Band levels 0...1, lowest band first; empty with no stretch.
    let levels: [Double]
    /// 0...1, at the beat's speed.
    let pulse: Double

    /// The level at `fraction` of the way from the lowest band to the
    /// highest; a gentle drift when there are none.
    func level(_ fraction: Double) -> Double {
        guard !levels.isEmpty else { return 0.35 + 0.15 * sin(time * 0.4 + fraction * 6) }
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
    case spiral, flower, mandala, tree

    var title: String {
        switch self {
        case .spiral: "Spiral"
        case .flower: "Flower"
        case .mandala: "Mandala"
        case .tree: "Tree"
        }
    }

    func draw(in context: inout GraphicsContext, size: CGSize, mood: Mood) {
        context.blendMode = .plusLighter
        let centre = CGPoint(x: size.width / 2, y: size.height / 2)
        let radius = min(size.width, size.height) / 2
        switch self {
        case .spiral: Self.spiral(&context, centre, radius, mood)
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
