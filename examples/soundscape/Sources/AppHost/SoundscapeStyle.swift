#if os(iOS)
@preconcurrency import SoundscapeFFI
import ForgeAppKit
import ForgeUI
import SwiftUI
import UIKit

// Soundscape's own look (docs/design.md): sizes, motion and the shelves its
// screens are built from. Shared pieces come from ForgeUI; these are the
// app's identity.

/// Sizes and spacing on Soundscape's 4-point scale.
enum SoundscapeMetrics {
    static let rowArtwork: CGFloat = 44
    static let shelfArtwork: CGFloat = 150
    static let screenEdge: CGFloat = 20
    static let shelfGap: CGFloat = 12
    static let sectionGap: CGFloat = 24
    static let nowPlayingEdge: CGFloat = 28
}

/// The app's motion, on ForgeUI's vocabulary (ForgeMotion), each with its
/// Reduce Motion form.
enum SoundscapeMotion {
    /// Artwork easing between playing and paused, and other springy moves.
    static var artworkSpring: Animation { ForgeMotion.emphasised.animation }
    /// The background following a new song's colours.
    static var paletteFade: Animation { ForgeMotion.ambient.animation }

    static func spring(reduced: Bool) -> Animation? { ForgeMotion.emphasised.animation(reduceMotion: reduced) }
    static func palette(reduced: Bool) -> Animation? { ForgeMotion.ambient.animation(reduceMotion: reduced) }
    /// A new song's words and artwork arriving together. It runs under
    /// Reduce Motion too, where the words only cross-fade (see `songChange`).
    static var songChange: Animation { ForgeMotion.standard.animation }
}

extension View {
    /// The words of the song playing, changing with the song: the old
    /// line fades up and away as the new one rises into place, on the same
    /// timing as the artwork. Under Reduce Motion they only cross-fade.
    func songChange<ID: Hashable>(_ id: ID) -> some View {
        modifier(SongChange(id: id))
    }

    /// A heart that bounces when something becomes a favourite, and only
    /// then: losing one gets the fill change alone. No bounce under Reduce
    /// Motion.
    func heartBounce(on: Bool) -> some View {
        modifier(HeartBounce(on: on))
    }
}

private struct SongChange<ID: Hashable>: ViewModifier {
    let id: ID
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        ZStack(alignment: .leading) {
            content
                .id(id)
                .transition(reduceMotion ? .opacity : .asymmetric(
                    insertion: .opacity.combined(with: .offset(y: 6)),
                    removal: .opacity.combined(with: .offset(y: -6))))
        }
        .animation(SoundscapeMotion.songChange, value: id)
    }
}

private struct HeartBounce: ViewModifier {
    let on: Bool
    @State private var bounces = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .contentTransition(.symbolEffect(.replace))
            .symbolEffect(.bounce, value: bounces)
            .onChange(of: on) { was, now in
                if now, !was, !reduceMotion { bounces += 1 }
            }
    }
}

/// How an artwork tile, card or grid cell answers a touch: it dims and
/// gives a little under the finger, and comes back when let go. No give
/// under Reduce Motion, only the dimming. Rows in a List keep the system
/// highlight instead.
struct SoundscapeTilePress: ButtonStyle {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .opacity(configuration.isPressed ? 0.75 : 1)
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.97 : 1)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

extension ButtonStyle where Self == SoundscapeTilePress {
    /// See `SoundscapeTilePress`.
    static var soundscapeTile: SoundscapeTilePress { SoundscapeTilePress() }
}

extension Font {
    /// Soundscape's own headings: rounded, bold.
    static var shelfTitle: Font { .system(.title2, design: .rounded).weight(.bold) }
}

/// A titled row of things that scrolls sideways, with an optional link to
/// all of them.
struct Shelf<Item: Identifiable, Cell: View>: View {
    let title: LocalizedStringKey
    let items: [Item]
    var seeAll: ListenRoute? = nil
    var identifier: String
    @ViewBuilder let cell: (Item) -> Cell
    /// The first tile in view. A shelf in a `List` row (album, artist and
    /// Jamendo pages) loses its sideways place when the row scrolls away
    /// and is drawn again; this brings it back to where it was left.
    @State private var position: Item.ID?

    var body: some View {
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .firstTextBaseline) {
                    Text(title)
                        .font(.shelfTitle)
                        .accessibilityAddTraits(.isHeader)
                    Spacer()
                    if let seeAll {
                        // A button, not a NavigationLink: in a List row with
                        // the shelf's tiles, a link would open them all.
                        ForgeSurfaceLink(seeAll) {
                            Text("See All").font(.subheadline).foregroundStyle(.tint)
                        }
                        // "See All Recently Played", not five "See All"s.
                        .accessibilityLabel(Text("See All ") + Text(title))
                        .accessibilityIdentifier("\(identifier).seeAll")
                    }
                }
                .padding(.horizontal, SoundscapeMetrics.screenEdge)
                ScrollView(.horizontal, showsIndicators: false) {
                    LazyHStack(alignment: .top, spacing: SoundscapeMetrics.shelfGap) {
                        ForEach(items) { cell($0) }
                    }
                    .scrollTargetLayout()
                }
                // Margins rather than padding, so a restored position lines
                // its tile up with the screen edge, as the first one is.
                .contentMargins(.horizontal, SoundscapeMetrics.screenEdge, for: .scrollContent)
                // forgeBar's room is for vertical lists, not this row.
                .contentMargins(.bottom, 0, for: .scrollContent)
                .scrollPosition(id: $position, anchor: .leading)
                .scrollClipDisabled()
            }
        }
    }
}

/// An artwork tile with a title and a subtitle under it, for shelves and
/// grids. `size` nil fills the width it is given (a grid column).
/// A list row's line of text: one line, as the system's lists keep it,
/// except at the accessibility text sizes, where it wraps so a title is
/// never cut down to a word or two (S13). Shelf tiles do the same.
private struct RowLines: ViewModifier {
    let accessibilityLines: Int
    @Environment(\.dynamicTypeSize) private var typeSize

    func body(content: Content) -> some View {
        content.lineLimit(typeSize.isAccessibilitySize ? accessibilityLines : 1)
    }
}

extension View {
    /// A row's title: up to three lines at the accessibility sizes.
    func rowTitleLines() -> some View { modifier(RowLines(accessibilityLines: 3)) }
    /// A row's second line (artist, details): up to two.
    func rowDetailLines() -> some View { modifier(RowLines(accessibilityLines: 2)) }
}

struct ArtworkTile: View {
    let title: String
    let subtitle: String?
    let url: String?
    var size: CGFloat? = SoundscapeMetrics.shelfArtwork
    var circle = false
    /// On the phone, coming or failed, beside the title.
    var download: DownloadState = .notDownloaded
    /// What the tile opens: its page grows out of the artwork, not the
    /// words under it (docs/design.md, Layered Navigation).
    var opens: ListenRoute? = nil
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        VStack(alignment: circle ? .center : .leading, spacing: 6) {
            Group {
                if let size {
                    Artwork(title: title, url: url, size: size, circle: circle)
                } else {
                    GeometryReader { proxy in
                        Artwork(title: title, url: url, size: proxy.size.width, circle: circle)
                    }
                    .aspectRatio(1, contentMode: .fit)
                }
            }
            .modifier(SurfaceSource(route: opens))
            VStack(alignment: circle ? .center : .leading, spacing: 1) {
                HStack(spacing: 4) {
                    Text(title)
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(.primary)
                        .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
                    DownloadBadge(state: download)
                }
                if let subtitle {
                    Text(subtitle)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                }
            }
            .multilineTextAlignment(circle ? .center : .leading)
        }
        .frame(width: size)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

/// Marks a view as where `route` grows from, when there is one
/// (`forgeSurfaceSource`).
private struct SurfaceSource: ViewModifier {
    let route: ListenRoute?

    @ViewBuilder func body(content: Content) -> some View {
        if let route {
            content.forgeSurfaceSource(route)
        } else {
            content
        }
    }
}

// MARK: Placeholders (S12)

/// One of a placeholder's stand-in items, for a `Shelf` still loading.
struct PlaceholderItem: Identifiable {
    let id: Int

    static func many(_ count: Int) -> [PlaceholderItem] { (0..<count).map(PlaceholderItem.init) }
}

/// Words a placeholder is measured with. Never read: they are redacted,
/// and VoiceOver hears the block's "Loading …" instead.
enum PlaceholderWords {
    static let titles = ["Placeholder song", "A longer placeholder title", "Song title"]
    static let subtitle = "Placeholder artist"

    static func title(_ index: Int) -> String { titles[index % titles.count] }
}

extension View {
    /// A block still loading whose shape is known (S12): the real views
    /// fed with placeholder words, greyed by `.redacted(reason: .placeholder)`
    /// (`Artwork` draws a plain shape), still (nothing shimmers: waiting is
    /// not news, so it doesn't move), not touchable, and one VoiceOver
    /// element saying what is loading.
    func loadingPlaceholder(_ label: Text, identifier: String) -> some View {
        redacted(reason: .placeholder)
            .allowsHitTesting(false)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(label)
            .accessibilityIdentifier(identifier)
    }
}

/// A shelf still loading: the shelf itself, with artwork tiles. Put it
/// inside a `loadingPlaceholder` block.
struct PlaceholderShelf: View {
    let title: LocalizedStringKey
    var count = 5
    var circle = false

    var body: some View {
        Shelf(title: title, items: PlaceholderItem.many(count), identifier: "placeholder") { item in
            ArtworkTile(title: PlaceholderWords.title(item.id), subtitle: circle ? nil : PlaceholderWords.subtitle,
                        url: nil, circle: circle)
        }
    }
}

/// List rows still loading, drawn as `CatalogueRow` and `TrackRow` are
/// (artwork and two lines), in one list row so VoiceOver hears one
/// "Loading …" and not each fake row. Put it inside a `loadingPlaceholder`.
struct PlaceholderRows: View {
    var count = 8

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(0..<count, id: \.self) { index in
                if index > 0 {
                    Divider().padding(.leading, SoundscapeMetrics.rowArtwork + 12)
                }
                HStack(spacing: 12) {
                    Artwork(title: "", size: SoundscapeMetrics.rowArtwork)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(PlaceholderWords.title(index)).lineLimit(1)
                        Text(PlaceholderWords.subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 6)
            }
        }
    }
}

extension ForgeNotice {
    /// A catalogue or the take server not answering while the screen still
    /// has something to show (S12): the one look for it everywhere, at the
    /// top of the screen it is about, with at most one way on.
    static func unreachable(_ message: String, action: ForgeStateAction? = nil) -> ForgeNotice {
        ForgeNotice(message, systemImage: "exclamationmark.icloud", action: action)
    }
}

extension ForgeStateAction {
    /// The way on when a catalogue can't answer (S12): the songs already on
    /// this iPhone, which play with no connection. Nil when none are.
    @MainActor
    static func onThisIPhone(_ model: ListenModel, identifier: String, open: @escaping () -> Void) -> ForgeStateAction? {
        model.offline.downloaded > 0 ? ForgeStateAction("Songs on This iPhone", identifier: identifier, action: open) : nil
    }
}

/// Loads the palette of a song's artwork (a tiny thumbnail of it), or its
/// stand-in's colours when it has none or the picture can't be read.
enum ArtworkPaletteLoader {
    /// `behind` is for Now Playing, which draws the cover, or its stand-in,
    /// blurred behind the text: a stand-in then gets a palette that allows
    /// for its layer, so it shows and drifts like a cover.
    static func palette(title: String, url: String?, behind: Bool = false) async -> ArtworkPalette {
        guard let url, let link = URL(string: url),
              let image = await ForgeImages.thumbnail(from: link, maxPixels: 24),
              let palette = ArtworkPalette.from(rgba: rgba(image))
        else { return behind ? .standInBehind(title: title) : .standIn(title: title) }
        return palette
    }

    /// A song's artwork as a tiny thumbnail's premultiplied RGBA bytes, for
    /// the Lighting Lab; nil when there is none or it can't be read.
    static func pixels(url: String?) async -> [UInt8]? {
        guard let url, let link = URL(string: url),
              let image = await ForgeImages.thumbnail(from: link, maxPixels: 24)
        else { return nil }
        return rgba(image)
    }

    /// The image's pixels as premultiplied RGBA bytes.
    private static func rgba(_ image: CGImage) -> [UInt8] {
        let width = max(image.width, 1)
        let height = max(image.height, 1)
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        let drawn: Bool = bytes.withUnsafeMutableBytes { buffer in
            guard let context = CGContext(
                data: buffer.baseAddress, width: width, height: height,
                bitsPerComponent: 8, bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ) else { return false }
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        return drawn ? bytes : []
    }
}

extension View {
    /// The model's Undo banner over this screen. The queue's Undo goes to
    /// the player; the rest to the model.
    func soundscapeBanner(model: ListenModel, player: TakePlayer) -> some View {
        forgeBanner(Bindable(model).banner) { action in
            switch action {
            case .queue(let index, let position):
                player.putBack(index: index, position: position)
            case .queueAdded(let indexes, let trackIds):
                player.takeBack(indexes: indexes, trackIds: trackIds)
            default:
                Task { await model.undo(action) }
            }
        }
    }
}

// MARK: Layered Navigation (docs/design.md)

/// The look of surfaces that stack and float.
enum SoundscapeSurface {
    /// An overlay's corners (Up Next, Add to Playlist).
    static let overlayRadius = CGFloat(ForgeRadius.standard.xl)
}

extension View {
    /// An overlay that floats over the surface that opened it: translucent,
    /// so that surface shows through, unless Reduce Transparency is on.
    func soundscapeOverlay() -> some View {
        modifier(SoundscapeOverlay())
    }
}

private struct SoundscapeOverlay: ViewModifier {
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    func body(content: Content) -> some View {
        content
            .presentationBackground(reduceTransparency
                ? AnyShapeStyle(Color(uiColor: .systemBackground))
                : AnyShapeStyle(.thinMaterial))
            .presentationCornerRadius(SoundscapeSurface.overlayRadius)
    }
}

extension PaletteColor {
    var color: Color { Color(red: red, green: green, blue: blue) }
}
// MARK: - Glass

extension View {
    /// Liquid Glass on iOS 26 for a control that floats over content (the
    /// mini-player); the frosted material it had before on iOS 17 to 25
    /// (ForgeUI's `forgeGlass`).
    func soundscapeGlass<S: InsettableShape>(in shape: S) -> some View {
        forgeGlass(.regular, interactive: true, in: shape)
            .ambientLight(.ambient, treatments: [.edge], in: shape)
    }

    /// The round backing of Now Playing's small buttons over the artwork's
    /// colours: clear glass on iOS 26, a faint white disc before. No extra
    /// dim: the background under them is the artwork palette, already
    /// darkened so white keeps 4.5:1 (ArtworkPalette). Every one wears a
    /// fine edge in the song's light (Level 1); one that is on (Like, a
    /// saved station) is lit at Level 2.
    func nowPlayingCircle(selected: Bool = false) -> some View {
        forgeGlass(.clear, interactive: true, in: Circle())
            .ambientLight(selected ? .interactive : .ambient,
                          treatments: selected ? AmbientLighting.everyday : [.edge],
                          in: Circle())
    }
}

/// One line of text that, when it is too long for its space, shows the
/// rest by gliding once to its end, resting, and easing back, then waits
/// a while before doing it again (S8). It only moves while `active` (the
/// song playing); otherwise, and under Reduce Motion, it is truncated as
/// usual. VoiceOver always hears the whole text.
struct MarqueeText: View {
    let text: String
    var active = true

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var textWidth: CGFloat = 0
    @State private var boxWidth: CGFloat = 0
    @State private var shift: CGFloat = 0

    /// Points a second: slow enough to read as it goes.
    private static let speed: CGFloat = 30
    private static let fade: CGFloat = 16

    private var overflow: CGFloat { max(textWidth - boxWidth, 0) }
    private var moves: Bool { active && !reduceMotion && overflow > 1 }

    var body: some View {
        // The truncated line sets the height (with Dynamic Type) and is
        // what shows when nothing moves.
        Text(text)
            .lineLimit(1)
            .frame(maxWidth: .infinity, alignment: .leading)
            .opacity(moves ? 0 : 1)
            .overlay(alignment: .leading) {
                if moves {
                    Text(text)
                        .lineLimit(1)
                        .fixedSize()
                        .offset(x: shift)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .mask(edgeFade)
                }
            }
            .background(alignment: .leading) {
                // Measures the whole line without showing it.
                Text(text)
                    .lineLimit(1)
                    .fixedSize()
                    .hidden()
                    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { textWidth = $0 }
            }
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { boxWidth = $0 }
            .clipped()
            .accessibilityElement()
            .accessibilityLabel(text)
            .task(id: "\(text)|\(moves)|\(Int(overflow))") { await glide() }
    }

    /// Fades the edge the text runs under: the trailing one at rest, both
    /// while it glides.
    private var edgeFade: some View {
        HStack(spacing: 0) {
            LinearGradient(colors: [shift < 0 ? .clear : .black, .black], startPoint: .leading, endPoint: .trailing)
                .frame(width: Self.fade)
            Rectangle()
            LinearGradient(colors: [.black, .clear], startPoint: .leading, endPoint: .trailing)
                .frame(width: Self.fade)
        }
    }

    private func glide() async {
        shift = 0
        guard moves else { return }
        let distance = overflow + Self.fade
        let duration = Double(distance / Self.speed)
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            withAnimation(.linear(duration: duration)) { shift = -distance }
            try? await Task.sleep(for: .seconds(duration + 2))
            guard !Task.isCancelled else { return }
            withAnimation(ForgeMotion.standard.animation) { shift = 0 }
            try? await Task.sleep(for: .seconds(12))
        }
    }
}
#endif
