#if os(iOS)
import ForgeUI
@preconcurrency import SoundscapeFFI
import SwiftUI
import UIKit

/// The Experience (docs/stretch.md, docs/visual-engine.md): full-screen
/// visuals drawn live and moved by the sound. Whatever is playing (a
/// stretch, a song, Beats) is heard by Rust's `SoundAnalyser`
/// (SoundListening.swift), and Rust's `SceneDirector` turns what it hears
/// into a scene frame: eased levels, a distance travelled that grows with
/// the loudness, shockwaves from strong hits, a glow on each hit and a
/// palette that moves on with each new section. The picture pulses with
/// Beats when they're on, else the music's beat. Tap to show the presets,
/// the Journey, the palette and Close; the screen stays awake.
///
/// Presets are data from Rust (`presets.rs`): a world, a palette, the
/// world's shape and how the music moves it. Choosing one cross-fades to
/// it; the Journey moves to the next at a new section of the music. Three
/// GPU worlds (Metal, `WorldShaders.swift`): Bloom, a kaleidoscope of
/// petals with the Flower of Life over it; Flow, warped colour fields;
/// Tunnel, a flight down a fractal tunnel. A finger swirls or steers them,
/// and Rust's `VisualGovernor` chooses frame rate and resolution as the
/// phone warms. If Metal can't build the worlds, Canvas draws Garden, the
/// three old scenes (mandala, Flower of Life, seed spiral) as one.
///
/// Gentle on the eyes by design: the pulse never goes faster than twice a
/// second and the glow comes back at most three times a second (WCAG
/// 2.3.1 allows three flashes); with Dim Flashing Lights on, the glow,
/// shockwaves and every change of brightness are kept small and the pulse
/// is a slow breath. Reduce Motion slows travel to a fifth; with nothing
/// playing the world draws 30 times a second or fewer.
struct ExperienceView: View {
    @Environment(StretchPlayer.self) private var stretch
    @Environment(BeatsPlayer.self) private var beats
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityDimFlashingLights) private var dimFlashingLights
    @AppStorage("soundscape.experience.preset") private var presetId = "lotus"
    @AppStorage("soundscape.experience.journey") private var journey = false
    /// A palette's key, or empty for each preset's own.
    @AppStorage("soundscape.experience.paletteChoice") private var paletteChoice = ""
    @State private var showingControls = true
    @State private var listener = SoundListener()
    @State private var feed = SceneFeed()
    @State private var worldTouch = WorldTouch()
    @State private var worldStats = WorldStats()
    @AppStorage("soundscape.experience.performance") private var showingPerformance = false

    private static let presets = scenePresets()
    private static let palettes = scenePalettes()

    private var drawsWorld: Bool { worldStats.failure == nil }

    private var preset: ScenePreset? { Self.presets.first { $0.id == presetId } }

    private var chosenPalette: ScenePalette? { Self.palettes.first { $0.key == paletteChoice } }

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            Group {
                if drawsWorld {
                    world
                } else {
                    canvas
                }
            }
            .ignoresSafeArea()
            .accessibilityElement()
            .accessibilityLabel(drawsWorld ? "\(preset?.name ?? "Experience") visuals" : "Garden visuals")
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
            feed.start(preset: presetId, journey: journey, palette: chosenPalette)
            listener.start()
        }
        .onChange(of: presetId) { _, id in feed.choose(id) }
        .onChange(of: journey) { _, on in feed.setJourney(on) }
        .onChange(of: paletteChoice) { _, _ in feed.setPalette(chosenPalette) }
        // The Journey moved on: remember where it got to.
        .onChange(of: feed.presetId) { _, id in
            if let id, id != presetId { presetId = id }
        }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            listener.stop()
        }
    }

    private var comfort: SceneComfort {
        SceneComfort(calm: dimFlashingLights, reduceMotion: reduceMotion)
    }

    /// Garden on Canvas, for when Metal can't build a world.
    private var canvas: some View {
        TimelineView(.animation(minimumInterval: 1.0 / framesPerSecond)) { timeline in
            let t = timeline.date.timeIntervalSinceReferenceDate
            let heard = listener.isHearing ? listener.features(at: timeline.date) : nil
            let frame = feed.frame(heard: heard, at: t, comfort: comfort)
            Canvas { context, size in
                let mood = Mood(
                    time: reduceMotion ? t * 0.2 : t,
                    frame: frame,
                    pulse: Self.pulse(at: t, beatHz: beats.isOn ? beats.settings.beatHz : nil,
                                      heard: heard, calm: dimFlashingLights)
                )
                Garden.draw(in: &context, size: size, mood: mood)
            }
        }
    }

    /// The Metal worlds; a finger swirls or steers them.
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

    /// What the world reads each frame: Rust's scene frame from what the
    /// analyser hears, and the pulse.
    private var worldSample: @MainActor () -> WorldSample {
        let comfort = comfort
        let stretch = stretch
        let beats = beats
        let listener = listener
        let feed = feed
        return {
            let now = Date()
            let t = now.timeIntervalSinceReferenceDate
            let heard = listener.isHearing ? listener.features(at: now) : nil
            return WorldSample(
                frame: feed.frame(heard: heard, at: t, comfort: comfort),
                pulse: Self.pulse(at: t, beatHz: beats.isOn ? beats.settings.beatHz : nil,
                                  heard: heard, calm: comfort.calm),
                calm: comfort.calm,
                reduceMotion: comfort.reduceMotion,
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
                        .ambientLight(.ambient, treatments: [.edge], in: Circle())
                }
                .accessibilityLabel("Close")
                .accessibilityIdentifier("experience.close")
                Spacer()
                if drawsWorld {
                    Button {
                        showingPerformance.toggle()
                    } label: {
                        Image(systemName: "gauge.with.dots.needle.33percent")
                            .frame(width: 44, height: 44)
                            .background(.ultraThinMaterial, in: Circle())
                            .ambientLight(.ambient, treatments: [.edge], in: Circle())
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
                            .ambientLight(.ambient, treatments: [.edge], in: Circle())
                    }
                    .accessibilityLabel(stretch.isPlaying ? "Pause" : "Play")
                    .accessibilityIdentifier("experience.playPause")
                }
            }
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
                    .ambientLight(.ambient, treatments: [.edge], in: RoundedRectangle(cornerRadius: 8))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityIdentifier("experience.performanceSummary")
            }
            Spacer()
            presetStrip
            HStack {
                Toggle(isOn: $journey) {
                    Label("Journey", systemImage: "sparkles")
                }
                .toggleStyle(.forgeChoice)
                .accessibilityHint("Moves to the next preset when the music changes section")
                .accessibilityIdentifier("experience.journey")
                Spacer()
                Menu {
                    Picker("Palette", selection: $paletteChoice) {
                        Text("Preset’s Own").tag("")
                        ForEach(Self.palettes, id: \.key) { palette in
                            Text(palette.title).tag(palette.key)
                        }
                    }
                } label: {
                    Label(chosenPalette?.title ?? "Preset’s Own", systemImage: "paintpalette")
                }
                .accessibilityLabel("Palette, \(chosenPalette?.title ?? "preset’s own")")
                .accessibilityIdentifier("experience.palette")
            }
            .buttonStyle(.bordered)
            Text(drawsWorld ? "Drag to \((preset?.world ?? .bloom).touchVerb) · tap to hide the controls" : "Tap anywhere to hide the controls")
                .font(.caption)
                .foregroundStyle(.white.opacity(0.6))
        }
        .padding()
        .foregroundStyle(.white)
        .environment(\.colorScheme, .dark)
    }

    /// Every preset, in the Journey's order, as a strip of buttons.
    private var presetStrip: some View {
        ScrollViewReader { reader in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(Self.presets, id: \.id) { item in
                        let selected = item.id == presetId
                        Button {
                            // Tell the director first, in the same step, so
                            // nothing queued can come between.
                            feed.choose(item.id)
                            presetId = item.id
                        } label: {
                            VStack(spacing: 2) {
                                Text(item.name).font(.subheadline.weight(.semibold))
                                Text(item.world.title).font(.caption2).opacity(0.7)
                            }
                        }
                        .buttonStyle(.forgeChoice(isSelected: selected))
                        .id(item.id)
                        .accessibilityLabel("\(item.name), \(item.world.title)")
                        .accessibilityIdentifier("experience.preset.\(item.id)")
                    }
                }
                .padding(.horizontal, 2)
            }
            .onAppear { reader.scrollTo(presetId, anchor: .center) }
            .onChange(of: presetId) { _, id in
                withAnimation { reader.scrollTo(id, anchor: .center) }
            }
        }
        .accessibilityIdentifier("experience.presets")
    }
}

/// Rust's scene director and the time of its last frame. A frame taken
/// while the picture is drawn changes no view state at once; when the
/// Journey moves on, `presetId` follows just after.
@MainActor
@Observable
final class SceneFeed {
    @ObservationIgnored private let director = SceneDirector()
    @ObservationIgnored private var last: Double?
    /// The newest preset, from the director or a choice; a publication
    /// queued earlier reads this, so it never undoes a later choice.
    @ObservationIgnored private var latest: String?
    /// The preset the director is showing, once it has drawn a frame.
    private(set) var presetId: String?

    func start(preset: String, journey: Bool, palette: ScenePalette?) {
        director.setPalette(palette: palette)
        _ = director.choosePreset(id: preset)
        director.setJourney(on: journey)
    }

    func choose(_ id: String) {
        guard director.choosePreset(id: id) else { return }
        latest = id
        presetId = id
    }
    func setJourney(_ on: Bool) { director.setJourney(on: on) }
    func setPalette(_ palette: ScenePalette?) { director.setPalette(palette: palette) }

    /// The scene frame at `t` (seconds), from what is heard now.
    func frame(heard: SoundFeatures?, at t: Double, comfort: SceneComfort) -> SceneFrame {
        let elapsed = last.map { t - $0 } ?? 0
        last = t
        let frame = director.frame(heard: heard, seconds: elapsed, comfort: comfort)
        if frame.presetId != latest {
            latest = frame.presetId
            Task { @MainActor in
                if self.presetId != self.latest { self.presetId = self.latest }
            }
        }
        return frame
    }
}

/// What Garden draws from at one moment.
struct Mood {
    let time: Double
    let frame: SceneFrame
    /// 0...1, at the beat's speed.
    let pulse: Double

    /// The band level at `fraction` of the way from the lowest band to the
    /// highest.
    func level(_ fraction: Double) -> Double {
        let levels = frame.bands
        guard !levels.isEmpty else { return 0 }
        let at = min(max(fraction, 0), 1) * Double(levels.count - 1)
        let low = Int(at.rounded(.down))
        let high = min(low + 1, levels.count - 1)
        let part = at - Double(low)
        return levels[low] * (1 - part) + levels[high] * part
    }

    func colour(_ t: Double, brightness: Double = 1, opacity: Double) -> Color {
        let rgb = ScenePalette.colour(t, terms: frame.layers.last?.palette ?? [], hue: frame.hue)
        return Color(red: rgb.x * brightness, green: rgb.y * brightness, blue: rgb.z * brightness, opacity: opacity)
    }
}

extension SceneWorld {
    var title: String {
        switch self {
        case .bloom: "Bloom"
        case .flow: "Flow"
        case .tunnel: "Tunnel"
        }
    }

    /// Its fragment function in `WorldShaders.swift`.
    var fragment: String {
        switch self {
        case .bloom: "bloom_fragment"
        case .flow: "flow_fragment"
        case .tunnel: "tunnel_fragment"
        }
    }

    /// What a drag does, for the hint under the controls.
    var touchVerb: String {
        switch self {
        case .bloom, .flow: "swirl"
        case .tunnel: "steer"
        }
    }
}

extension ScenePalette {
    var title: String {
        switch self {
        case .spectrum: "Spectrum"
        case .ember: "Ember"
        case .ocean: "Ocean"
        case .dusk: "Dusk"
        case .aurora: "Aurora"
        case .psychedelic: "Psychedelic"
        case .cosmos: "Cosmos"
        }
    }

    /// What the choice is saved as.
    var key: String { title.lowercased() }

    /// The colour at `t`, each channel 0...1, as the shaders' `tint`, from
    /// a palette's twelve terms (offset, amount, frequency, phase): the hue
    /// moves every channel's phase on by the same amount.
    static func colour(_ t: Double, terms k: [Double], hue: Double = 0) -> SIMD3<Double> {
        guard k.count >= 12 else { return SIMD3(1, 1, 1) }
        func channel(_ i: Int) -> Double {
            let value = k[i] + k[3 + i] * cos(2 * .pi * (k[6 + i] * t + k[9 + i] + hue))
            return min(max(value, 0), 1)
        }
        return SIMD3(channel(0), channel(1), channel(2))
    }
}

/// The Canvas fallback: the old Mandala, Flower of Life and seed spiral
/// drawn together, moved by travel rather than the clock, with the
/// shockwaves as rings.
enum Garden {
    static func draw(in context: inout GraphicsContext, size: CGSize, mood: Mood) {
        context.blendMode = .plusLighter
        let centre = CGPoint(x: size.width / 2, y: size.height / 2)
        let radius = min(size.width, size.height) / 2
        mandala(&context, centre, radius, mood)
        spiral(&context, centre, radius * 0.55, mood)
        flower(&context, centre, radius, mood)
        shockwaves(&context, centre, radius, mood)
    }

    /// Sunflower seeds on the golden angle (Fibonacci phyllotaxis): the
    /// centre follows the bass, the rim the highs.
    private static func spiral(_ c: inout GraphicsContext, _ centre: CGPoint, _ radius: Double, _ mood: Mood) {
        let golden = Double.pi * (3 - sqrt(5))
        let count = 300
        let spin = mood.frame.travel * 0.1
        let spread = radius * 1.15 / sqrt(Double(count))
        for i in 0..<count {
            let fraction = Double(i) / Double(count)
            let level = mood.level(fraction)
            let angle = Double(i) * golden + spin
            let r = spread * sqrt(Double(i)) * (0.92 + 0.08 * mood.pulse)
            let point = CGPoint(x: centre.x + cos(angle) * r, y: centre.y + sin(angle) * r)
            let dot = 1.2 + 4 * level * (0.6 + 0.4 * fraction)
            c.fill(Path(ellipseIn: CGRect(x: point.x - dot, y: point.y - dot, width: dot * 2, height: dot * 2)),
                   with: .color(mood.colour(fraction * 0.6, brightness: 0.5 + 0.5 * level,
                                            opacity: 0.45 + 0.45 * level)))
        }
    }

    /// The Flower of Life (19 circles), turning against the mandala and
    /// swelling with the beat; a hit brightens it.
    private static func flower(_ c: inout GraphicsContext, _ centre: CGPoint, _ radius: Double, _ mood: Mood) {
        let r = radius * 0.28 * (0.95 + 0.07 * mood.pulse)
        let turn = -mood.frame.travel * 0.03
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
        let light = 0.2 + 0.5 * mood.frame.mid + 0.3 * mood.frame.glow
        for (i, p) in centres.enumerated() {
            let fraction = Double(i) / Double(centres.count - 1)
            c.stroke(Path(ellipseIn: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2)),
                     with: .color(mood.colour(0.55 + fraction * 0.2, opacity: light)),
                     lineWidth: 1 + 1.5 * mood.level(fraction))
        }
    }

    /// A kaleidoscope: twelve-fold petals, one ring per band, the rings
    /// turning in turn as the music travels.
    private static func mandala(_ c: inout GraphicsContext, _ centre: CGPoint, _ radius: Double, _ mood: Mood) {
        let folds = 12
        let rings = max(mood.frame.bands.count, 6)
        for ring in 0..<rings {
            let fraction = Double(ring) / Double(rings - 1)
            let level = mood.level(fraction)
            let distance = radius * (0.12 + 0.82 * fraction)
            let length = radius * (0.06 + 0.22 * level) * (0.9 + 0.2 * mood.pulse)
            let width = length * 0.45
            let twist = mood.frame.travel * (ring.isMultiple(of: 2) ? 0.05 : -0.05) * (1 + fraction)
            for k in 0..<folds {
                let angle = Double(k) / Double(folds) * 2 * .pi + twist
                var petal = c
                petal.translateBy(x: centre.x, y: centre.y)
                petal.rotate(by: .radians(angle))
                let rect = CGRect(x: distance - length / 2, y: -width / 2, width: length, height: width)
                petal.fill(Path(ellipseIn: rect),
                           with: .color(mood.colour(fraction * 0.8, brightness: 0.6 + 0.4 * level,
                                                    opacity: 0.15 + 0.45 * level)))
                petal.stroke(Path(ellipseIn: rect), with: .color(.white.opacity(0.06 + 0.25 * level)),
                             lineWidth: 0.6)
            }
        }
    }

    /// Rings moving out from the centre, one for each shockwave.
    private static func shockwaves(_ c: inout GraphicsContext, _ centre: CGPoint, _ radius: Double, _ mood: Mood) {
        for (age, power) in zip(mood.frame.shockAges, mood.frame.shockPowers) where power > 0 {
            let r = age * 0.9 * radius
            let opacity = power * exp(-age * 1.2)
            c.stroke(Path(ellipseIn: CGRect(x: centre.x - r, y: centre.y - r, width: r * 2, height: r * 2)),
                     with: .color(mood.colour(0.3, opacity: opacity)), lineWidth: 2 + 4 * power)
        }
    }
}
#endif
