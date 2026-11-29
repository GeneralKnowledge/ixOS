#if os(iOS)
import ForgeUI
import SwiftUI

// The Lighting Lab (docs/ambient-lighting.md): one glass card lit each of
// the five ways, at the three levels, in colour taken from the artwork.
// A prototype to judge on the phone before any of it reaches Soundscape's
// screens or ForgeUI. Library › More › Lighting Lab.
//
// The lit surfaces themselves are AmbientLightingViews.swift.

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
