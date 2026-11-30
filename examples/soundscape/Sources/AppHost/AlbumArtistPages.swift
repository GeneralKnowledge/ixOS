#if os(iOS)
@preconcurrency import SoundscapeFFI
import ForgeAppKit
import ForgeUI
import SwiftUI
import UIKit

// S4 (docs/design.md): an album and an artist as pages, in the colours of
// their artwork, with Play and Shuffle up top and more to go on to below.

// MARK: The artwork's colours behind a page

extension View {
    /// The artwork's colours washing down from the top of a list, fading
    /// into the system background, like Now Playing's but quieter.
    func artworkBackdrop(title: String, url: String?) -> some View {
        modifier(ArtworkBackdrop(title: title, url: url))
    }
}

private struct ArtworkBackdrop: ViewModifier {
    let title: String
    let url: String?
    @State private var palette: ArtworkPalette?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorScheme) private var colorScheme

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background(alignment: .top) {
                ZStack(alignment: .top) {
                    Color(uiColor: .systemBackground)
                    if let palette {
                        LinearGradient(
                            colors: [palette.top.color.opacity(colorScheme == .dark ? 0.7 : 0.45),
                                     palette.bottom.color.opacity(colorScheme == .dark ? 0.35 : 0.15),
                                     .clear],
                            startPoint: .top, endPoint: .bottom
                        )
                        .frame(height: 520)
                        .transition(.opacity)
                    }
                }
                .ignoresSafeArea()
                .accessibilityHidden(true)
            }
            .task(id: "\(title)|\(url ?? "")") {
                let found = await ArtworkPaletteLoader.palette(title: title, url: url)
                withAnimation(SoundscapeMotion.palette(reduced: reduceMotion)) { palette = found }
            }
    }
}

/// Play, Shuffle and (when there is one) a station, side by side.
struct PageActions: View {
    let disabled: Bool
    let play: (_ shuffle: Bool) -> Void
    var station: (() -> Void)? = nil
    let identifier: String

    var body: some View {
        HStack(spacing: 12) {
            // Play first and filled (S10): the one thing most people came for.
            button("Play", systemImage: "play.fill", id: "\(identifier).play", prominent: true) { play(false) }
                .disabled(disabled)
            button("Shuffle", systemImage: "shuffle", id: "\(identifier).shuffle") { play(true) }
                .disabled(disabled)
            if let station {
                Button(action: station) {
                    Image(systemName: "dot.radiowaves.left.and.right")
                        .font(.headline)
                        .frame(minWidth: 44, minHeight: 44)
                }
                .buttonStyle(.bordered)
                .accessibilityLabel("Start Station")
                .accessibilityIdentifier("\(identifier).station")
            }
        }
        .listRowBackground(Color.clear)
        .listRowSeparator(.hidden)
        .listRowInsets(EdgeInsets(top: 4, leading: SoundscapeMetrics.screenEdge,
                                  bottom: 12, trailing: SoundscapeMetrics.screenEdge))
    }

    @ViewBuilder
    private func button(_ title: String, systemImage: String, id: String, prominent: Bool = false,
                        action: @escaping () -> Void) -> some View {
        let button = Button(action: action) {
            Label(title, systemImage: systemImage)
                .font(.headline)
                .frame(maxWidth: .infinity, minHeight: 44)
        }
        .accessibilityIdentifier(id)
        if prominent {
            button.buttonStyle(.borderedProminent)
        } else {
            button.buttonStyle(.bordered)
        }
    }
}

/// A shelf inside a list: the row reaches both edges so it scrolls under
/// them.
extension View {
    func shelfRow() -> some View {
        listRowInsets(EdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0))
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
    }
}

// MARK: An album

/// An album: its artwork large over its colours, the artist to go to, Play
/// and Shuffle, the songs by number, how long it is, and more by the artist.
struct AlbumView: View {
    let model: ListenModel
    let player: TakePlayer
    let album: LibraryAlbum

    @State private var editingArtwork = false
    @Environment(\.forgeOpenSurface) private var openSurface
    @Environment(\.songActions) private var actions

    private var current: LibraryAlbum { model.library.albums.first { $0.id == album.id } ?? album }
    private var artist: LibraryArtist? { model.library.artists.first { $0.id == current.artistId } }

    var body: some View {
        let tracks = model.tracks(of: current)
        let others = artist.map { model.albums(of: $0).filter { $0.id != current.id } } ?? []
        List {
            header(tracks)
            PageActions(disabled: tracks.isEmpty, play: { shuffle in
                player.play(model.queue(tracks), shuffle: shuffle)
            }, station: artist.map { a -> () -> Void in
                { actions.startRadio(.artist(id: a.id), "\(a.name) Station") }
            },
               identifier: "album")
            Section {
                ForEach(Array(tracks.enumerated()), id: \.element.id) { index, track in
                    TrackRow(
                        model: model, player: player, track: track,
                        number: track.number ?? UInt32(index + 1),
                        showDetails: { openSurface(ListenRoute.track(track.id)) }
                    ) {
                        player.play(model.queue(tracks, from: index))
                    }
                }
            } footer: {
                Text(albumLength(tracks))
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("album.length")
            }
            Section {
                AlbumDownloadButton(model: model, tracks: tracks)
            }
            .listRowBackground(Color.clear)
            if let artist, !others.isEmpty {
                Shelf(title: "More by \(artist.name)", items: others, identifier: "album.moreByArtist") { other in
                    ForgeSurfaceLink(ListenRoute.album(other)) {
                        ArtworkTile(title: other.title, subtitle: nil, url: other.artworkUrl,
                                    download: model.downloadState(of: model.tracks(of: other)),
                                    opens: .album(other))
                    }
                    .buttonStyle(.soundscapeTile)
                    .accessibilityIdentifier("album.otherAlbum")
                    .contextMenu {
                        AlbumMenu(model: model, player: player, album: other, identifier: "album.otherAlbum")
                    } preview: {
                        ArtworkPreview(title: other.title, subtitle: other.artist, url: other.artworkUrl)
                    }
                }
                .shelfRow()
            }
        }
        .listStyle(.plain)
        .artworkBackdrop(title: current.title, url: current.artworkUrl)
        .navigationTitle(current.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                FavouriteButton(model: model, id: current.id, identifier: "album.favourite")
            }
            ToolbarItem(placement: .primaryAction) {
                Menu("More", systemImage: "ellipsis.circle") {
                    AlbumMenu(model: model, player: player, album: current, identifier: "album")
                    Button("Artwork", systemImage: "photo") { editingArtwork = true }
                        .accessibilityIdentifier("album.artwork")
                }
                .accessibilityIdentifier("album.more")
            }
        }
        .forgeFeedback(model.feedback)
        .sheet(isPresented: $editingArtwork) {
            ArtworkSheet(model: model, title: current.title, url: current.artworkUrl,
                         target: .album(id: current.id), circle: false)
        }
    }

    private func header(_ tracks: [LibraryTrack]) -> some View {
        VStack(spacing: 8) {
            Artwork(title: current.title, url: current.artworkUrl, size: 260)
                .shadow(color: .black.opacity(0.25), radius: 18, y: 10)
                .padding(.bottom, 8)
            Text(current.title)
                .font(.system(.title2, design: .rounded).weight(.bold))
                .multilineTextAlignment(.center)
                .accessibilityAddTraits(.isHeader)
            if let artist {
                ForgeSurfaceLink(ListenRoute.artist(artist)) {
                    // No artwork here: the artist grows out of their name.
                    Text(artist.name).font(.title3).foregroundStyle(.tint)
                        .forgeSurfaceSource(ListenRoute.artist(artist))
                }
                .buttonStyle(.plain)
                .accessibilityHint("Opens the artist")
                .accessibilityIdentifier("album.artist")
            } else {
                Text(current.artist).font(.title3).foregroundStyle(.secondary)
            }
            if let genre = Self.genre(tracks) {
                Text(genre.uppercased())
                    .font(.caption.weight(.semibold))
                    .tracking(0.6)
                    .foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.top, 8)
        .listRowBackground(Color.clear)
        .listRowSeparator(.hidden)
    }

    /// The genre most of its songs carry, if any.
    static func genre(_ tracks: [LibraryTrack]) -> String? {
        let named = tracks.compactMap(\.genre).filter { !$0.isEmpty }
        let counts = Dictionary(named.map { ($0, 1) }, uniquingKeysWith: +)
        return counts.max { $0.value < $1.value || ($0.value == $1.value && $0.key > $1.key) }?.key
    }

    /// "5 songs, 18 minutes".
    private func albumLength(_ tracks: [LibraryTrack]) -> String {
        let seconds = tracks.compactMap(\.durationSeconds).reduce(0, +)
        let songs = "\(tracks.count) \(tracks.count == 1 ? "song" : "songs")"
        guard seconds > 0 else { return songs }
        let minutes = Int((seconds / 60).rounded())
        return "\(songs), \(minutes) \(minutes == 1 ? "minute" : "minutes")"
    }
}

// MARK: An artist

/// An artist: their picture over its colours, Play, Shuffle and their
/// station, Top Songs (all of them a tap away), albums as a shelf, and,
/// when their songs came from Jamendo, everything Jamendo has by them:
/// albums, EPs and singles, not only the songs in the library.
struct ArtistView: View {
    let model: ListenModel
    let player: TakePlayer
    let artist: LibraryArtist

    @State private var editingArtwork = false
    @Environment(\.forgeOpenSurface) private var openSurface
    @State private var showingAll = false
    @Environment(\.songActions) private var actions
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Everything Jamendo has by this artist, once asked.
    @State private var jamendo: JamendoArtistPage?
    @State private var jamendoProblem: String?
    @State private var jamendoAttempt = 0

    /// The artist as the library has it now (artwork may have changed).
    private var current: LibraryArtist { model.library.artists.first { $0.id == artist.id } ?? artist }

    var body: some View {
        let albums = model.albums(of: current)
        let tracks = model.tracks(of: current)
        let top = model.topTracks(of: current)
        let shown = showingAll ? tracks : top
        List {
            header
            PageActions(disabled: tracks.isEmpty, play: { shuffle in
                player.play(model.queue(tracks), shuffle: shuffle)
            }, station: { actions.startRadio(.artist(id: current.id), "\(current.name) Station") },
               identifier: "artist")
            Section {
                ForEach(Array(shown.enumerated()), id: \.element.id) { index, track in
                    TrackRow(model: model, player: player, track: track, showDetails: { openSurface(ListenRoute.track(track.id)) }) {
                        player.play(model.queue(shown, from: index))
                    }
                }
                if tracks.count > top.count {
                    Button(showingAll ? "Show Top Songs" : "Show All \(tracks.count) Songs") {
                        withForgeAnimation(.standard, reduceMotion: reduceMotion) { showingAll.toggle() }
                    }
                    .accessibilityIdentifier("artist.allSongs")
                }
            } header: {
                Text(showingAll ? "Songs" : "Top Songs")
                    .font(.shelfTitle)
                    .foregroundStyle(.primary)
                    .textCase(nil)
                    .accessibilityAddTraits(.isHeader)
            }
            if !albums.isEmpty {
                Shelf(title: jamendo == nil ? "Albums" : "Your Albums", items: albums, identifier: "artist.albums") { album in
                    ForgeSurfaceLink(ListenRoute.album(album)) {
                        ArtworkTile(title: album.title, subtitle: "\(album.trackCount) \(album.trackCount == 1 ? "song" : "songs")",
                                    url: album.artworkUrl,
                                    download: model.downloadState(of: model.tracks(of: album)),
                                    opens: .album(album))
                    }
                    .buttonStyle(.soundscapeTile)
                    .accessibilityIdentifier("artist.album")
                    .contextMenu {
                        AlbumMenu(model: model, player: player, album: album, identifier: "artist.album")
                    } preview: {
                        ArtworkPreview(title: album.title, subtitle: album.artist, url: album.artworkUrl)
                    }
                }
                .shelfRow()
            }
            if jamendoTrack(in: tracks) != nil {
                onJamendo
            }
        }
        .listStyle(.plain)
        .artworkBackdrop(title: current.name, url: current.artworkUrl)
        .navigationTitle(current.name)
        .navigationBarTitleDisplayMode(.inline)
        .task(id: "\(jamendoTrack(in: tracks) ?? "")|\(jamendoAttempt)") { await loadJamendo(tracks) }
        .onChange(of: model.resumes) {
            if jamendo == nil && jamendoProblem == nil { jamendoAttempt += 1 }
        }
        .refreshable {
            model.refreshJamendo()
            jamendoAttempt += 1
        }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                FavouriteButton(model: model, id: current.id, identifier: "artist.favourite")
            }
            ToolbarItem(placement: .primaryAction) {
                Button("Artwork", systemImage: "photo") { editingArtwork = true }
                    .accessibilityIdentifier("artist.artwork")
            }
        }
        .sheet(isPresented: $editingArtwork) {
            ArtworkSheet(model: model, title: current.name, url: current.artworkUrl,
                         target: .artist(id: current.id), circle: true)
        }
    }

    /// A Jamendo song of this artist's in the library, to find them on
    /// Jamendo by; nil when none came from there.
    /// A song merged into another counts too (its id is in `merged`).
    private func jamendoTrack(in tracks: [LibraryTrack]) -> String? {
        tracks.lazy.flatMap { [$0.id] + $0.merged.map(\.id) }.first { $0.hasPrefix("jamendo:") }
    }

    /// Everything on Jamendo by the artist, or why it isn't here yet.
    @ViewBuilder
    private var onJamendo: some View {
        // A refresh that fails says so above what is still shown.
        if let jamendoProblem {
            Section {
                ForgeNotice.unreachable(
                    "More by \(current.name) on Jamendo can't load. \(jamendoProblem)",
                    action: ForgeStateAction("Try Again", identifier: "artist.jamendoRetry") { jamendoAttempt += 1 }
                )
                .listRowInsets(EdgeInsets(top: 8, leading: SoundscapeMetrics.screenEdge,
                                          bottom: 8, trailing: SoundscapeMetrics.screenEdge))
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
            }
        }
        if let jamendo {
            JamendoReleases(model: model, player: player, page: jamendo,
                            identifier: "artist.jamendo", onJamendo: true)
            SimilarJamendoArtists(model: model, artistId: jamendo.artist.id, identifier: "artist.jamendo")
            Section {
                Button("Open Their Jamendo Page", systemImage: "sparkles") {
                    actions.go(.jamendoArtist(.id(jamendo.artist.id, name: jamendo.artist.name)))
                }
                .accessibilityIdentifier("artist.moreOnJamendo")
            } footer: {
                Text("Music from Jamendo, each track under its artist's Creative Commons licence.")
            }
        } else if jamendoProblem == nil {
            // Still asking (S12): their albums' shelf, waiting where it
            // will be.
            PlaceholderShelf(title: "Albums on Jamendo", count: 3)
                .loadingPlaceholder(Text("Finding more by \(current.name) on Jamendo"),
                                    identifier: "artist.jamendoLoading")
                .shelfRow()
        }
    }

    private func loadJamendo(_ tracks: [LibraryTrack]) async {
        guard let trackId = jamendoTrack(in: tracks) else { return }
        jamendoProblem = nil
        let artist = await model.canonical(.ofTrack(trackId, name: current.name))
        switch await model.jamendoArtist(artist) {
        case .success(let page): jamendo = page
        case .failure(let failure): if !failure.stopped { jamendoProblem = failure.message }
        }
    }

    private var header: some View {
        ArtistHero(name: current.name, detail: TakeFormat.artistSummary(current), url: current.artworkUrl)
    }
}

// MARK: An artist as a place

/// The top of an artist's page (S10): their picture edge to edge, their
/// name large over its foot, as an artist opens in Apple Music, for the
/// library's artists and Jamendo's alike. The picture is cropped from the
/// middle of the square; a darker foot keeps the white name readable over
/// any picture, and with no picture the coloured stand-in fills it.
struct ArtistHero: View {
    let name: String
    let detail: String?
    let url: String?

    /// Tall enough to be a place, never more than about half the screen;
    /// taller at large text sizes so the name keeps its room.
    @ScaledMetric(relativeTo: .largeTitle) private var height: CGFloat = 340

    var body: some View {
        GeometryReader { proxy in
            // The larger side, so a hero taller than wide (accessibility
            // sizes) is still covered; the frame crops the rest.
            Artwork(title: name, url: url, size: max(proxy.size.width, proxy.size.height, 1), square: true)
                .frame(width: proxy.size.width, height: proxy.size.height)
                .clipped()
        }
        .frame(height: height)
        .overlay {
            LinearGradient(colors: [.clear, .clear, .black.opacity(0.6)], startPoint: .top, endPoint: .bottom)
        }
        .overlay(alignment: .bottomLeading) {
            VStack(alignment: .leading, spacing: 4) {
                Text(name)
                    .font(.system(.largeTitle, design: .rounded).weight(.heavy))
                    .foregroundStyle(.white)
                    .minimumScaleFactor(0.6)
                    .lineLimit(2)
                if let detail {
                    Text(detail)
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(.white.opacity(0.85))
                }
            }
            .padding(.horizontal, SoundscapeMetrics.screenEdge)
            .padding(.bottom, 16)
        }
        .clipped()
        // The picture says nothing VoiceOver needs; the name is the page's
        // heading.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([name, detail].compactMap { $0 }.joined(separator: ", "))
        .accessibilityAddTraits(.isHeader)
        .listRowInsets(EdgeInsets())
        .listRowBackground(Color.clear)
        .listRowSeparator(.hidden)
        .padding(.bottom, 12)
    }
}
#endif
