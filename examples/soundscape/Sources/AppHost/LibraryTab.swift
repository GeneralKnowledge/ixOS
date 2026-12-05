#if os(iOS)
@preconcurrency import SoundscapeFFI
import ForgeAppKit
import ForgeUI
import SwiftUI

// MARK: The Library tab

/// Your music by kind (playlists, artists, albums, songs, favourites,
/// downloads), then the albums added lately as artwork.
struct LibraryTab: View {
    let model: ListenModel
    let player: TakePlayer
    let editServer: () -> Void

    @Environment(LiveRadioModel.self) private var live
    @State private var showingLightingLab = false
    @State private var importing = false
    @AppStorage("soundscape.tab") private var tab: SoundscapeTab = .library

    private var collection: MusicCollection { model.collection }
    private var library: Library { model.library }

    var body: some View {
        List {
            if let problem = model.refreshProblem {
                Section {
                    ForgeNotice(problem, systemImage: "exclamationmark.icloud")
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                        .accessibilityIdentifier("library.refreshProblem")
                }
            }
            Section {
                category("Playlists", systemImage: "music.note.list", route: .playlists,
                         count: collection.playlists.count, identifier: "library.playlists")
                category("Artists", systemImage: "music.mic", route: .artists,
                         count: library.artists.count, identifier: "library.artists")
                category("Albums", systemImage: "square.stack", route: .albums,
                         count: library.albums.count, identifier: "library.albums")
                category("Songs", systemImage: "music.note", route: .songs,
                         count: library.tracks.count, identifier: "library.songs")
                category("Favourites", systemImage: "heart", route: .favourites,
                         count: collection.favouriteTracks.count + collection.favouriteAlbums.count
                             + collection.favouriteArtists.count,
                         identifier: "library.favourites")
                category("Downloaded", systemImage: "arrow.down.circle", route: .downloads,
                         count: Int(model.offline.downloaded), identifier: "library.downloads")
                category("Recently Played", systemImage: "clock", route: .recent,
                         count: nil, identifier: "library.recent")
                category("Stations", systemImage: "dot.radiowaves.left.and.right", route: .liveSaved,
                         count: live.kept.saved.count, identifier: "library.stations")
                let toPick = model.toPick.count
                if toPick > 0 {
                    category("To Pick", systemImage: "checkmark.circle.badge.questionmark", route: .toPick,
                             count: toPick, identifier: "library.toPick")
                }
                if !model.duplicates.isEmpty {
                    category("Same Song, Several Sources", systemImage: "square.on.square", route: .duplicates,
                             count: model.duplicates.count, identifier: "library.duplicates")
                }
            }
            let recent = Array(library.albums.sorted { $0.updatedMs > $1.updatedMs }.prefix(12))
            if !recent.isEmpty {
                Section {
                    AlbumGrid(albums: recent, identifier: "library.recentAlbum", model: model, player: player)
                        .listRowInsets(EdgeInsets(top: 8, leading: 0, bottom: 8, trailing: 0))
                        .listRowBackground(Color.clear)
                } header: {
                    Text("Recently Added")
                        .font(.shelfTitle)
                        .foregroundStyle(.primary)
                        .textCase(nil)
                        .accessibilityAddTraits(.isHeader)
                }
            }
        }
        .listStyle(.insetGrouped)
        .navigationTitle("Library")
        .refreshable { await model.loadLibrary(fresh: true) }
        .toolbar {
            ToolbarItem(placement: .secondaryAction) {
                ImportMusicButton(model: model)
            }
            ToolbarItem(placement: .secondaryAction) {
                Button(model.server == nil ? "Add Take Server" : "Take Server", systemImage: "server.rack",
                       action: editServer)
                    .accessibilityIdentifier("listen.server")
            }
            ToolbarItem(placement: .secondaryAction) {
                Button("Lighting Lab", systemImage: "light.max") { showingLightingLab = true }
                    .accessibilityIdentifier("library.lightingLab")
            }
        }
        .sheet(isPresented: $showingLightingLab) {
            // A design prototype (docs/ambient-lighting.md), lit by what is playing.
            LightingLab(song: player.current.map {
                LightingLabSong(title: $0.song, artist: $0.artist, artworkUrl: $0.artworkUrl)
            })
        }
        .overlay {
            if library.tracks.isEmpty {
                ForgeStateView.empty(
                    "No Music Yet", systemImage: "music.note.list",
                    description: "Import songs from Files, or add free music from Discover.",
                    action: ForgeStateAction("Import Music", identifier: "library.emptyImport") { importing = true },
                    secondary: ForgeStateAction("Browse Discover", identifier: "library.emptyDiscover") {
                        tab = .discover
                    }
                )
            }
        }
        .musicImporter(isPresented: $importing, model: model)
    }

    private func category(
        _ title: LocalizedStringKey, systemImage: String, route: ListenRoute, count: Int?, identifier: String
    ) -> some View {
        NavigationLink(value: route) {
            ForgeRow(title, systemImage: systemImage, accent: .purple) {
                if let count, count > 0 {
                    Text(count, format: .number)
                }
            }
        }
        .accessibilityIdentifier(identifier)
    }
}

/// Albums as artwork, two to a row (three or more on a wide screen).
struct AlbumGrid: View {
    let albums: [LibraryAlbum]
    let identifier: String
    /// Shows each album's download sign, and with `player` its long-press
    /// menu (`AlbumMenu`).
    var model: ListenModel? = nil
    var player: TakePlayer? = nil

    private let columns = [GridItem(.adaptive(minimum: 150), spacing: 16, alignment: .top)]

    var body: some View {
        LazyVGrid(columns: columns, alignment: .leading, spacing: 20) {
            ForEach(albums) { album in
                ForgeSurfaceLink(ListenRoute.album(album)) {
                    ArtworkTile(title: album.title, subtitle: album.artist, url: album.artworkUrl, size: nil,
                                download: model.map { $0.downloadState(of: $0.tracks(of: album)) } ?? .notDownloaded,
                                opens: .album(album))
                }
                .buttonStyle(.soundscapeTile)
                .accessibilityIdentifier(identifier)
                .modifier(AlbumTileMenu(model: model, player: player, album: album, identifier: identifier))
            }
        }
        .padding(.horizontal, 4)
    }
}

/// An album tile's long press: its menu (`AlbumMenu`) under a larger
/// preview of its artwork. None without the model.
private struct AlbumTileMenu: ViewModifier {
    let model: ListenModel?
    let player: TakePlayer?
    let album: LibraryAlbum
    let identifier: String

    @ViewBuilder func body(content: Content) -> some View {
        if let model {
            content
                .contextMenu {
                    AlbumMenu(model: model, player: player, album: album, identifier: identifier)
                } preview: {
                    ArtworkPreview(title: album.title, subtitle: album.artist, url: album.artworkUrl)
                }
        } else {
            content
        }
    }
}

// MARK: Songs, albums, artists

/// Every song, with Play and Shuffle at the top.
struct SongsView: View {
    let model: ListenModel
    let player: TakePlayer
    @Environment(\.forgeOpenSurface) private var openSurface

    var body: some View {
        let tracks = model.library.tracks
        List {
            Section {
                PlayShuffleButtons(disabled: tracks.isEmpty) { shuffle in
                    player.play(model.queue(tracks), shuffle: shuffle)
                }
            }
            Section("\(tracks.count) \(tracks.count == 1 ? "Song" : "Songs")") {
                ForEach(Array(tracks.enumerated()), id: \.element.id) { index, track in
                    TrackRow(model: model, player: player, track: track, showDetails: { openSurface(ListenRoute.track(track.id)) }) {
                        player.play(model.queue(tracks, from: index))
                    }
                }
            }
        }
        .navigationTitle("Songs")
        .overlay {
            if tracks.isEmpty {
                ForgeStateView.empty("No Songs", systemImage: "music.note",
                                     description: "Songs you add or import show here.")
            }
        }
    }
}

/// Every album as artwork.
struct AlbumsView: View {
    let model: ListenModel
    let player: TakePlayer

    var body: some View {
        let albums = model.library.albums
        ScrollView {
            AlbumGrid(albums: albums, identifier: "library.album", model: model, player: player)
                .padding(.horizontal, SoundscapeMetrics.screenEdge - 4)
                .padding(.vertical, 12)
        }
        .navigationTitle("Albums")
        .overlay {
            if albums.isEmpty {
                ForgeStateView.empty("No Albums", systemImage: "square.stack",
                                     description: "Albums show here once they have songs in your library.")
            }
        }
    }
}

/// Every artist, each with their picture in a circle.
struct ArtistsView: View {
    let model: ListenModel

    var body: some View {
        let artists = model.library.artists
        List(artists) { artist in
            NavigationLink(value: ListenRoute.artist(artist)) { ArtistRow(artist: artist) }
                .accessibilityIdentifier("library.artist")
        }
        .listStyle(.plain)
        .navigationTitle("Artists")
        .overlay {
            if artists.isEmpty {
                ForgeStateView.empty("No Artists", systemImage: "music.mic",
                                     description: "Artists show here once they have songs in your library.")
            }
        }
    }
}
#endif
