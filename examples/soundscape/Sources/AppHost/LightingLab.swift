#if os(iOS)
import ForgeUI
import SwiftUI

// The Lighting Lab (docs/ambient-lighting.md): one glass card lit each of
// the five ways, at the three levels, in colour taken from the artwork.
// A prototype to judge on the phone before any of it reaches Soundscape's
// screens or ForgeUI. Library › More › Lighting Lab.
//
// SwiftUI only: native glass (ForgeUI's forgeGlass) with gradients over and
// behind it. Metal waits until the phone shows SwiftUI can't do a treatment
// well enough (docs/ambient-lighting.md, "Where Metal comes in").

// MARK: The lit surface (the proposed AmbientGlassSurface)

/// How one surface is lit: the shared light, how strongly, and which of
/// the five treatments it wears.
struct AmbientLighting: Equatable {
    var palette: LightingPalette
    var level: LightingLevel
    var treatments: Set<LightingTreatment>
}

extension View {
    /// Native glass in `shape`, lit by `lighting`. The light follows the
    /// appearance and the person's accessibility settings by itself, and
    /// eases to a new palette rather than switching.
    func ambientGlass<S: InsettableShape>(_ lighting: AmbientLighting, in shape: S) -> some View {
        modifier(AmbientGlass(lighting: lighting, shape: shape))
    }
}

private struct AmbientGlass<S: InsettableShape>: ViewModifier {
    let lighting: AmbientLighting
    let shape: S
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    func body(content: Content) -> some View {
        let intensity = LightingIntensity.at(lighting.level).adapted(
            reduceMotion: reduceMotion,
            reduceTransparency: reduceTransparency,
            increaseContrast: contrast == .increased
        )
        let layers = LightLayers(
            palette: lighting.palette.adapted(darkAppearance: colorScheme == .dark),
            intensity: intensity,
            treatments: lighting.treatments,
            shape: shape,
            dark: colorScheme == .dark
        )
        // Only Level 3 moves, so only it asks for frames.
        return TimelineView(.animation(minimumInterval: 1.0 / 30, paused: !intensity.animated)) { context in
            let turn = intensity.animated ? LightLayers<S>.turn(at: context.date, cycle: intensity.cycleSeconds) : 0
            content
                .background { layers.inside(turn: turn) }
                .forgeGlass(.regular, in: shape)
                .overlay { layers.edge(turn: turn) }
                .background { layers.glow(turn: turn) }
        }
        .animation(reduceMotion ? nil : .easeInOut(duration: 1.2), value: lighting.palette)
        .animation(.easeInOut(duration: 0.25), value: lighting.level)
    }
}

/// The light itself, layer by layer. Decoration only: never tapped, never
/// read by VoiceOver.
private struct LightLayers<S: InsettableShape> {
    let palette: LightingPalette
    let intensity: LightingIntensity
    let treatments: Set<LightingTreatment>
    let shape: S
    let dark: Bool

    /// How far round its slow turn the moving light is, 0 to 1.
    static func turn(at date: Date, cycle: Double) -> Double {
        date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: cycle) / cycle
    }

    /// Light on the glass, under the content: the artwork's tint and spill,
    /// iridescence, and the reflection.
    func inside(turn: Double) -> some View {
        ZStack {
            if treatments.contains(.content) {
                shape.fill(palette.tint.color.opacity(intensity.tintOpacity))
                // Light spilling from the artwork at the card's leading side.
                RadialGradient(
                    colors: [palette.glow.color.opacity(min(intensity.tintOpacity * 2.5, 0.5)), .clear],
                    center: UnitPoint(x: 0.12, y: 0.5), startRadius: 0, endRadius: 180
                )
            }
            if treatments.contains(.iridescence) {
                AngularGradient(
                    colors: palette.iridescentStops.map(\.color),
                    center: .center,
                    angle: .degrees(turn * 360)
                )
                .opacity(intensity.iridescenceOpacity)
                .blendMode(dark ? .plusLighter : .normal)
            }
            if treatments.contains(.reflection) {
                LinearGradient(stops: reflectionStops(turn: turn), startPoint: .topLeading, endPoint: .bottomTrailing)
                    .blendMode(dark ? .plusLighter : .normal)
                // A fine highlight along the top, where light catches the edge.
                shape.strokeBorder(
                    LinearGradient(colors: [.white.opacity(min(intensity.reflectionOpacity * 2, 0.6)), .clear],
                                   startPoint: .top, endPoint: .center),
                    lineWidth: 1
                )
            }
        }
        .clipShape(shape)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    /// Fine coloured light along the edge: the edge colour from the top
    /// leading corner, the glow colour at the bottom trailing one.
    @ViewBuilder func edge(turn: Double) -> some View {
        if treatments.contains(.edge) {
            shape.strokeBorder(
                AngularGradient(
                    colors: [
                        palette.edge.color,
                        palette.edge.color.opacity(0.15),
                        palette.glow.color.opacity(0.9),
                        palette.edge.color.opacity(0.15),
                        palette.edge.color,
                    ],
                    center: .center,
                    angle: .degrees(-135 + turn * 360)
                ),
                lineWidth: intensity.edgeWidth
            )
            .opacity(intensity.edgeOpacity)
            .blendMode(dark ? .plusLighter : .normal)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        }
    }

    /// Diffused light behind the surface, falling a little below it. At
    /// Level 3 it breathes, slowly.
    @ViewBuilder func glow(turn: Double) -> some View {
        if treatments.contains(.glow) {
            let breath = intensity.animated ? 0.85 + 0.15 * sin(turn * 4 * .pi) : 1
            shape.fill(palette.glow.color)
                .scaleEffect(1.02)
                .offset(y: 6)
                .blur(radius: intensity.glowRadius)
                .opacity(intensity.glowOpacity * breath)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }

    /// A soft diagonal band of light; at Level 3 it drifts to and fro.
    private func reflectionStops(turn: Double) -> [Gradient.Stop] {
        let centre = 0.35 + 0.3 * (0.5 - 0.5 * cos(turn * 2 * .pi))
        let light = Color.white.opacity(intensity.reflectionOpacity)
        return [
            .init(color: .white.opacity(0), location: centre - 0.25),
            .init(color: light, location: centre),
            .init(color: .white.opacity(0), location: centre + 0.25),
        ]
    }
}

/// A round glass control lit like the surface it sits on, one level
/// brighter while pressed (the proposed IlluminatedButton).
struct IlluminatedButtonStyle: ButtonStyle {
    let lighting: AmbientLighting

    func makeBody(configuration: Configuration) -> some View {
        var lit = lighting
        if configuration.isPressed { lit.level = lighting.level.raised }
        return configuration.label
            .font(.title3.weight(.semibold))
            .frame(width: 48, height: 48)
            .contentShape(Circle())
            .ambientGlass(lit, in: Circle())
            .scaleEffect(configuration.isPressed ? 0.94 : 1)
            .animation(.snappy(duration: 0.2), value: configuration.isPressed)
    }
}

// MARK: The lab

/// The song playing when the lab opened: its light is the first choice.
struct LightingLabSong: Equatable {
    let title: String
    let artist: String?
    let artworkUrl: String?
}

/// Where the lab takes its light from.
enum LightingSource: Hashable {
    case playing
    case sample(SampleArtwork)

    var id: String {
        switch self {
        case .playing: "playing"
        case .sample(let sample): sample.rawValue
        }
    }
}

/// One card in the lab: no light, each treatment alone, then all five.
private struct LabCard: Identifiable {
    let id: String
    let title: String
    let treatments: Set<LightingTreatment>

    static let all: [LabCard] =
        [LabCard(id: "none", title: "Glass Alone", treatments: [])]
        + LightingTreatment.allCases.map { LabCard(id: $0.rawValue, title: $0.title, treatments: [$0]) }
        + [LabCard(id: "all", title: "All Five Together", treatments: Set(LightingTreatment.allCases))]
}

struct LightingLab: View {
    let song: LightingLabSong?

    @Environment(\.dismiss) private var dismiss
    @Environment(\.colorScheme) private var colorScheme
    @State private var source: LightingSource
    @State private var level: LightingLevel = .ambient
    @State private var fromArtwork = true
    @State private var overArtwork = false
    /// The playing song's light, once its artwork is read.
    @State private var songLight: LightingPalette?
    /// The card whose button is on: lit one level up, as an active control.
    @State private var active: String?

    init(song: LightingLabSong?) {
        self.song = song
        _source = State(initialValue: song == nil ? .sample(.blueHour) : .playing)
    }

    private var light: LightingPalette {
        guard fromArtwork else { return .neutral }
        switch source {
        case .playing: return songLight ?? .standIn(title: song?.title ?? "")
        case .sample(let sample): return LightingPalette.from(rgba: sample.rgba) ?? .neutral
        }
    }

    private var title: String {
        switch source {
        case .playing: song?.title ?? ""
        case .sample(let sample): sample.title
        }
    }

    private var subtitle: String {
        switch source {
        case .playing: song?.artist ?? "Now Playing"
        case .sample: "Sample artwork"
        }
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 24) {
                    controls
                    ForEach(LabCard.all) { card in
                        cardView(card)
                    }
                    Text("Level 1 is how ordinary cards would look. Tap a button to see Level 2 on it, or hold it to see one level up. Light moves only at Level 3, and never with Reduce Motion.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                .padding(16)
            }
            .environment(\.colorScheme, overArtwork ? .dark : colorScheme)
            .background { backdrop.ignoresSafeArea() }
            .navigationTitle("Lighting Lab")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("lightingLab.done")
                }
            }
        }
        .task(id: song?.artworkUrl) {
            guard let song else { return }
            let bytes = await ArtworkPaletteLoader.pixels(url: song.artworkUrl)
            songLight = bytes.flatMap(LightingPalette.from(rgba:))
        }
    }

    private var controls: some View {
        VStack(alignment: .leading, spacing: 14) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 10) {
                    if song != nil {
                        sourceButton(.playing, title: "Now Playing")
                    }
                    ForEach(SampleArtwork.allCases, id: \.self) { sample in
                        sourceButton(.sample(sample), title: sample.title)
                    }
                }
            }
            Picker("Level", selection: $level) {
                ForEach(LightingLevel.allCases, id: \.self) { level in
                    Text("\(level.rawValue) \(level.title)").tag(level)
                }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("lightingLab.level")
            Toggle("Colour from Artwork", isOn: $fromArtwork)
                .accessibilityIdentifier("lightingLab.fromArtwork")
            Toggle("Over the Artwork", isOn: $overArtwork)
                .accessibilityIdentifier("lightingLab.overArtwork")
        }
    }

    private func sourceButton(_ choice: LightingSource, title: String) -> some View {
        Button {
            source = choice
        } label: {
            HStack(spacing: 8) {
                LabArtwork(source: choice, song: song, size: 24)
                Text(title)
            }
        }
        .buttonStyle(.forgeChoice(isSelected: source == choice))
        .accessibilityIdentifier("lightingLab.artwork.\(choice.id)")
    }

    private func cardView(_ card: LabCard) -> some View {
        let isActive = active == card.id
        return VStack(alignment: .leading, spacing: 8) {
            Text(card.title)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.secondary)
                .accessibilityAddTraits(.isHeader)
            HStack(spacing: 14) {
                LabArtwork(source: source, song: song, size: 56)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.headline)
                        .lineLimit(1)
                    Text(subtitle)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                Button {
                    active = isActive ? nil : card.id
                } label: {
                    Image(systemName: isActive ? "pause.fill" : "play.fill")
                }
                .buttonStyle(IlluminatedButtonStyle(lighting: AmbientLighting(
                    palette: light, level: isActive ? level.raised : level, treatments: card.treatments
                )))
                .accessibilityLabel(isActive ? "Pause" : "Play")
                .accessibilityHint("Lights the button only; nothing plays")
                .accessibilityIdentifier("lightingLab.play.\(card.id)")
            }
            .padding(16)
            .ambientGlass(
                AmbientLighting(palette: light, level: level, treatments: card.treatments),
                in: RoundedRectangle(cornerRadius: CGFloat(ForgeRadius.standard.xl), style: .continuous)
            )
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("lightingLab.card.\(card.id)")
        }
    }

    /// Behind the cards: the screen's own background, or the artwork blown
    /// up and blurred, as Now Playing draws it, so the glass has colour to
    /// show through.
    @ViewBuilder private var backdrop: some View {
        if overArtwork {
            GeometryReader { proxy in
                let side = max(proxy.size.width, proxy.size.height)
                LabArtwork(source: source, song: song, size: side)
                    .blur(radius: 50, opaque: true)
                    .frame(width: proxy.size.width, height: proxy.size.height)
                    .overlay(Color.black.opacity(0.25))
            }
            .accessibilityHidden(true)
        } else {
            Color(uiColor: .systemGroupedBackground)
        }
    }
}

/// The picture a source's light comes from: the song's own artwork, or a
/// sample drawn from the very pixels the light is read from.
private struct LabArtwork: View {
    let source: LightingSource
    let song: LightingLabSong?
    let size: CGFloat

    var body: some View {
        switch source {
        case .playing:
            Artwork(title: song?.title ?? "", url: song?.artworkUrl, size: size)
        case .sample(let sample):
            ForgeThumbnail(width: size) {
                SampleArtworkPicture(sample: sample)
            }
            .accessibilityHidden(true)
        }
    }
}

private struct SampleArtworkPicture: View {
    let sample: SampleArtwork

    var body: some View {
        GeometryReader { proxy in
            Canvas { context, size in
                let side = SampleArtwork.side
                let cell = CGSize(width: size.width / CGFloat(side), height: size.height / CGFloat(side))
                for (index, colour) in sample.pixels.enumerated() {
                    let rect = CGRect(
                        x: CGFloat(index % side) * cell.width,
                        y: CGFloat(index / side) * cell.height,
                        width: cell.width + 0.5,
                        height: cell.height + 0.5
                    )
                    context.fill(Path(rect), with: .color(colour.color))
                }
            }
            .blur(radius: proxy.size.width / 16, opaque: true)
        }
    }
}

#endif
