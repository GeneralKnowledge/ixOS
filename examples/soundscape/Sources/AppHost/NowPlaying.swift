#if os(iOS)
@preconcurrency import SoundscapeFFI
import AVKit
import Combine
import ForgeAppKit
import ForgeUI
import MediaPlayer
import SwiftUI
import UIKit

/// The full player (docs/design.md, S3): the song's artwork as large as the
/// screen allows over its own colours, the position, the transport, volume,
/// and lyrics, AirPlay and the queue along the bottom. Lyrics show in
/// place of the artwork. In an A/B comparison, the A and B switch takes
/// the transport's place.
struct NowPlayingView: View {
    let model: ListenModel
    let player: TakePlayer
    let radio: Radio
    /// Closes the player and opens a screen in the tab underneath.
    let go: (ListenRoute) -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var palette = ArtworkPalette.standIn(title: "")
    @State private var showingLyrics = false
    @State private var showingQueue = false
    @State private var addingToPlaylist = false
    @State private var stretching = false
    @State private var showingBeats = false
    @State private var experiencing = false
    @Environment(BeatsPlayer.self) private var beats
    @Environment(StretchPlayer.self) private var stretch
    @Environment(LivePlayer.self) private var live
    /// A Jamendo lookup for Go to Album or Go to Artist; a newer one, or
    /// closing Now Playing, cancels it, so a late answer opens nothing.
    @State private var lookup: Task<Void, Never>?
    @Namespace private var artworkSpace

    var body: some View {
        ZStack {
            NowPlayingBackground(palette: palette,
                                 cover: player.current.map { NowPlayingBackground.Cover(id: $0.id, title: $0.song, url: $0.artworkUrl) },
                                 moving: player.isPlaying)
            if let current = player.current {
                VStack(spacing: 0) {
                    grabber
                    if showingLyrics, let lyrics = current.lyrics {
                        compactHeader(current)
                            .padding(.top, 8)
                        LyricsScroll(lyrics: lyrics, player: player, sung: .white, edge: 0)
                            .mask(fadeEdges)
                            // The words rise into the space the cover leaves
                            // as it shrinks into the header (S8).
                            .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(y: 24)))
                    } else {
                        bigArtwork(current)
                        titleRow(current)
                    }
                    rating(current)
                    radioRow(current)
                    NowPlayingScrubber(player: player)
                        .padding(.top, 14)
                    if let note = sleepNote {
                        Label(note, systemImage: "moon.zzz")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .padding(.top, 2)
                            .accessibilityIdentifier("nowPlayingSheet.sleepNote")
                    }
                    if player.isComparing { abSwitch } else { transport }
                    VolumeSlider()
                        .padding(.top, 4)
                    bottomBar(current)
                }
                .padding(.horizontal, SoundscapeMetrics.nowPlayingEdge)
                .padding(.bottom, 8)
            }
        }
        .environment(\.colorScheme, .dark)
        // Everything must fit one screen: the largest sizes stop at
        // accessibility 2, as the system's own player does.
        .dynamicTypeSize(...DynamicTypeSize.accessibility2)
        // VoiceOver: a two-finger scrub closes the player, a two-finger
        // double tap plays or pauses.
        .accessibilityAction(.escape) { dismiss() }
        .accessibilityAction(.magicTap) { stretch.isActive ? stretch.toggle() : player.toggle() }
        .onDisappear { lookup?.cancel() }
        .task(id: player.current?.artworkUrl ?? player.current?.song) {
            guard let current = player.current else { return }
            let found = await ArtworkPaletteLoader.palette(title: current.song, url: current.artworkUrl, behind: true)
            guard !Task.isCancelled else { return }
            withAnimation(SoundscapeMotion.palette(reduced: reduceMotion)) { palette = found }
        }
        .onChange(of: player.current?.lyrics == nil) { _, none in
            if none { showingLyrics = false }
        }
        .sheet(isPresented: $showingQueue) {
            QueueSheet(model: model, player: player)
        }
        .sheet(isPresented: $stretching) {
            if let current = player.current {
                StretchView(song: current, songSeconds: player.duration, music: player, live: live)
                    .environment(stretch)
                    .environment(beats)
            }
        }
        .sheet(isPresented: $showingBeats) {
            BeatsView().environment(beats).environment(stretch)
        }
        .fullScreenCover(isPresented: $experiencing) {
            ExperienceView().environment(stretch).environment(beats)
        }
        .sheet(isPresented: $addingToPlaylist) {
            if let trackId = player.current?.trackId {
                AddToPlaylistSheet(model: model, trackIds: [trackId])
            }
        }
        .forgeFeedback(model.feedback)
        .forgeFeedback(player.feedback)
    }

    // MARK: Parts

    /// A handle to pull the player down by, and a button that does the same.
    private var grabber: some View {
        ZStack {
            Capsule()
                .fill(.white.opacity(0.35))
                .frame(width: 40, height: 5)
                .accessibilityHidden(true)
            HStack {
                Button { dismiss() } label: {
                    Image(systemName: "chevron.down")
                        .font(.body.weight(.semibold))
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Close")
                .accessibilityIdentifier("nowPlayingSheet.close")
                Spacer()
            }
            .padding(.horizontal, -12)
        }
        .foregroundStyle(.white.opacity(0.8))
        .padding(.top, 4)
        .contentShape(Rectangle())
        // Pulling the top down closes the player, as the zoom does on iOS 18.
        .gesture(DragGesture(minimumDistance: 20).onEnded { drag in
            if drag.translation.height > 80 { dismiss() }
        })
    }

    private func bigArtwork(_ current: TakePlayer.Loaded) -> some View {
        GeometryReader { proxy in
            let side = max(min(proxy.size.width, proxy.size.height), 1)
            let playing = player.isPlaying || player.isComparing
            Artwork(title: current.song, url: current.artworkUrl, size: side)
                .id(current.id)
                .transition(.opacity)
                .matchedGeometryEffect(id: "artwork", in: artworkSpace)
                .shadow(color: .black.opacity(0.35), radius: 24, y: 12)
                // The cover's own colour, glowing faintly behind it.
                .ambientLight(.ambient, treatments: [.glow],
                              in: RoundedRectangle(cornerRadius: CGFloat(ForgeRadius.standard.l), style: .continuous))
                .scaleEffect(playing || reduceMotion ? 1 : 0.86)
                .animation(SoundscapeMotion.spring(reduced: reduceMotion), value: playing)
                .forgeAnimation(.standard, value: current.id)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .contentShape(Rectangle())
                // Swipe the cover for the next song or the one before.
                .skipSwipe(enabled: !player.isComparing && player.switching == nil,
                           hasNext: player.hasNext, hasPrevious: player.hasSongBefore,
                           next: { player.next() },
                           previous: { player.previous(restartFirst: false) })
        }
        .padding(.vertical, 20)
        .accessibilityHidden(true)
    }

    /// The small artwork row lyrics are read under.
    private func compactHeader(_ current: TakePlayer.Loaded) -> some View {
        HStack(spacing: 12) {
            Artwork(title: current.song, url: current.artworkUrl, size: 56)
                .matchedGeometryEffect(id: "artwork", in: artworkSpace)
            titles(current, font: .headline)
                .matchedGeometryEffect(id: "titles", in: artworkSpace, anchor: .leading)
            Spacer(minLength: 0)
            titleActions(current)
                .matchedGeometryEffect(id: "titleActions", in: artworkSpace, anchor: .trailing)
        }
        .padding(.bottom, 8)
    }

    private func titleRow(_ current: TakePlayer.Loaded) -> some View {
        HStack(alignment: .center, spacing: 12) {
            titles(current, font: .title3.bold())
                .matchedGeometryEffect(id: "titles", in: artworkSpace, anchor: .leading)
            Spacer(minLength: 0)
            titleActions(current)
                .matchedGeometryEffect(id: "titleActions", in: artworkSpace, anchor: .trailing)
        }
    }

    /// The song's title and artist; tapping them offers the album and the
    /// artist, as the artist line does in Apple Music.
    @ViewBuilder private func titles(_ current: TakePlayer.Loaded, font: Font) -> some View {
        if !player.isComparing, hasPlaces(current) {
            Menu {
                goToButtons(current, identifier: "nowPlayingSheet.titles")
            } label: {
                titleText(current, font: font)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows Go to Album and Go to Artist")
            .accessibilityIdentifier("nowPlayingSheet.titles")
        } else {
            titleText(current, font: font)
        }
    }

    private func titleText(_ current: TakePlayer.Loaded, font: Font) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            // A long title glides to show the rest while the song plays.
            MarqueeText(text: player.isComparing ? "Comparing · \(player.active == .a ? "A" : "B")" : current.song,
                        active: player.isPlaying)
                .font(font)
                .foregroundStyle(.white)
            Text(subtitle(current))
                .font(font == .headline ? .subheadline : .title3)
                .foregroundStyle(.white.opacity(ArtworkPalette.secondaryTextOpacity))
                .lineLimit(1)
        }
        // The words change with the song, together with the artwork.
        .songChange(current.id)
        .accessibilityElement(children: .combine)
    }

    private func subtitle(_ current: TakePlayer.Loaded) -> String {
        if player.isComparing { return current.song }
        return [current.artist, current.album].compactMap { $0 }.joined(separator: " · ")
            .nonEmpty ?? current.label
    }

    /// The heart and More, as one piece so they move together between the
    /// cover's row and the lyrics header.
    private func titleActions(_ current: TakePlayer.Loaded) -> some View {
        HStack(spacing: 12) {
            if let trackId = current.trackId, !player.isComparing {
                FavouriteButton(model: model, id: trackId, identifier: "nowPlayingSheet.favourite",
                                queued: player.currentQueued)
                    .labelStyle(.iconOnly)
                    .tint(.white)
                    .font(.title3)
                    .frame(width: 36, height: 36)
                    .nowPlayingCircle()
                    // The circle stays 36 pt; the target is 44 (S9).
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            moreMenu(current)
        }
    }

    // MARK: Go to Album, Go to Artist

    /// The song's album and artist in the library, else on Jamendo.
    private struct Places {
        var album: LibraryAlbum?
        var artist: LibraryArtist?
        /// The song on Jamendo (itself, or one merged into it).
        var jamendo: String?
    }

    private func places(_ current: TakePlayer.Loaded) -> Places {
        guard let trackId = current.trackId else { return Places() }
        let track = model.track(trackId)?.track
        let ids = [trackId] + (track?.merged.map(\.id) ?? [])
        let jamendo = model.jamendoClientId == nil ? nil : ids.first { $0.hasPrefix("jamendo:") }
        return Places(
            album: track.flatMap { t in model.library.albums.first { $0.id == t.albumId } },
            artist: track.flatMap { t in model.library.artists.first { $0.id == t.artistId } },
            jamendo: jamendo)
    }

    private func hasPlaces(_ current: TakePlayer.Loaded) -> Bool {
        let p = places(current)
        return p.album != nil || p.artist != nil || p.jamendo != nil
    }

    /// Go to Album and Go to Artist, each naming where it goes. A song
    /// not in the library goes to its Jamendo release and artist.
    @ViewBuilder
    private func goToButtons(_ current: TakePlayer.Loaded, identifier: String) -> some View {
        let p = places(current)
        if let album = p.album {
            goButton("Go to Album", detail: album.title, systemImage: "square.stack",
                     identifier: "\(identifier).goToAlbum") { go(.album(album)) }
        } else if let jamendo = p.jamendo, current.album != nil {
            goButton("Go to Album", detail: current.album, systemImage: "square.stack",
                     identifier: "\(identifier).goToAlbum") {
                look { await goToJamendoRelease(of: jamendo, artist: current.artist) }
            }
        }
        if let artist = p.artist {
            goButton("Go to Artist", detail: artist.name, systemImage: "music.mic",
                     identifier: "\(identifier).goToArtist") { go(.artist(artist)) }
        } else if let jamendo = p.jamendo {
            goButton("Go to Artist", detail: current.artist, systemImage: "music.mic",
                     identifier: "\(identifier).goToArtist") {
                look {
                    let artist = await model.canonical(.ofTrack(jamendo, name: current.artist))
                    if !Task.isCancelled { go(.jamendoArtist(artist)) }
                }
            }
        }
    }

    private func goButton(_ title: String, detail: String?, systemImage: String,
                          identifier: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Label {
                Text(title)
                if let detail { Text(detail) }
            } icon: {
                Image(systemName: systemImage)
            }
        }
        .accessibilityIdentifier(identifier)
    }

    /// The Jamendo release the song is on, found on its artist's page
    /// (kept on the phone after the first time); the artist's page when
    /// it isn't found there.
    /// Starts a lookup in place of any still running.
    private func look(_ work: @escaping @MainActor () async -> Void) {
        lookup?.cancel()
        lookup = Task { await work() }
    }

    private func goToJamendoRelease(of trackId: String, artist name: String?) async {
        let artist = await model.canonical(.ofTrack(trackId, name: name))
        let page = await model.jamendoArtist(artist)
        guard !Task.isCancelled else { return }
        guard case .success(let page) = page,
              let release = page.releases.first(where: { $0.tracks.contains { $0.id == trackId } })
        else {
            go(.jamendoArtist(artist))
            return
        }
        go(.jamendoRelease(release, artist: page.artist))
    }

    /// Everything that isn't playback: the playlist, where the song comes
    /// from, more like it, the sleep timer, how songs join, and Stop.
    private func moreMenu(_ current: TakePlayer.Loaded) -> some View {
        Menu {
            if let trackId = current.trackId, !player.isComparing {
                Button("Start Radio", systemImage: "dot.radiowaves.left.and.right") {
                    let title = "\(current.song) Radio"
                    Task { await radio.start(.track(id: trackId), title: title, model: model, player: player) }
                }
                .accessibilityIdentifier("nowPlayingSheet.startRadio")
                Button("Add to Playlist", systemImage: "text.badge.plus") { addingToPlaylist = true }
                    .accessibilityIdentifier("nowPlayingSheet.addToPlaylist")
                Section {
                    goToButtons(current, identifier: "nowPlayingSheet")
                }
                if trackId.hasPrefix("jamendo:"), model.jamendoClientId != nil {
                    Section("On Jamendo") {
                        Button(current.artist.map { "More by \($0)" } ?? "More by This Artist",
                               systemImage: "music.mic") {
                            go(.jamendoArtist(.ofTrack(trackId, name: current.artist)))
                        }
                        .accessibilityIdentifier("nowPlayingSheet.moreByArtist")
                        Button("More in This Genre", systemImage: "guitars") {
                            go(.jamendoMore(trackId: trackId, by: .genre))
                        }
                        .accessibilityIdentifier("nowPlayingSheet.moreInGenre")
                    }
                }
            }
            if !player.isComparing {
                Button(stretch.isActive ? "Stretching…" : "Stretch", systemImage: "waveform.path") {
                    stretching = true
                }
                .accessibilityIdentifier("nowPlayingSheet.stretch")
            }
            Button(beats.isOn ? "Beats On" : "Beats", systemImage: "waveform.circle") {
                showingBeats = true
            }
            .accessibilityIdentifier("nowPlayingSheet.beats")
            Button("Experience", systemImage: "sparkles") {
                experiencing = true
            }
            .accessibilityIdentifier("nowPlayingSheet.experience")
            Section {
                SleepTimerMenu(player: player)
                SpeedMenu(model: model, player: player)
                SkipMenu(model: model, player: player)
                if !player.isComparing {
                    CrossfadeMenu(model: model, player: player)
                }
            }
            Button("Stop", systemImage: "stop.fill", role: .destructive) {
                // Stop ends a stretch too: once the music closes there is
                // no way back to its controls but the lock screen.
                stretch.stop(handBack: false)
                player.stop()
                dismiss()
            }
            .accessibilityIdentifier("nowPlayingSheet.stop")
        } label: {
            Image(systemName: "ellipsis")
                .font(.body.weight(.bold))
                .foregroundStyle(.white)
                .frame(width: 36, height: 36)
                .nowPlayingCircle()
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .accessibilityLabel("More")
        .accessibilityIdentifier("nowPlayingSheet.more")
    }

    /// On the radio: the station's name, and Like and Dislike, which
    /// steer what it plays (Dislike also skips the song).
    @ViewBuilder private func radioRow(_ current: TakePlayer.Loaded) -> some View {
        if radio.isOn, let trackId = current.trackId, !player.isComparing {
            // Reading the revision redraws this row when a feeling changes.
            let feeling: Feeling? = { _ = model.feelingRevision; return model.feeling(trackId) }()
            HStack(spacing: 12) {
                Label(radio.title ?? "Radio", systemImage: "dot.radiowaves.left.and.right")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(.white.opacity(ArtworkPalette.secondaryTextOpacity))
                    .lineLimit(1)
                Spacer()
                if let seed = radio.seed {
                    let saved = model.isStationSaved(seed)
                    Button {
                        Task { await model.toggleStationSaved(seed, title: radio.title ?? "Station") }
                    } label: {
                        Image(systemName: saved ? "pin.fill" : "pin")
                            .frame(width: 36, height: 36)
                            .nowPlayingCircle(selected: saved)
                            // The circle stays 36 pt; the target is 44 (S9).
                            .frame(width: 44, height: 44)
                            .contentShape(Rectangle())
                    }
                    .accessibilityLabel(saved ? "Remove Saved Station" : "Save Station")
                    .accessibilityHint("Keeps it first in Hear Nonstop Music")
                    .accessibilityIdentifier("nowPlayingSheet.saveStation")
                }
                Button {
                    Task { await model.toggleFeeling(trackId, .dislike) }
                    if feeling != .dislike { player.next() }
                } label: {
                    Image(systemName: feeling == .dislike ? "hand.thumbsdown.fill" : "hand.thumbsdown")
                        .frame(width: 36, height: 36)
                        .nowPlayingCircle(selected: feeling == .dislike)
                        // The circle stays 36 pt; the target is 44 (S9).
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Dislike")
                .accessibilityValue(feeling == .dislike ? "On" : "Off")
                .accessibilityHint("Skips it and keeps it off the radio")
                .accessibilityIdentifier("nowPlayingSheet.dislike")
                Button {
                    Task { await model.toggleFeeling(trackId, .like) }
                } label: {
                    Image(systemName: feeling == .like ? "hand.thumbsup.fill" : "hand.thumbsup")
                        .frame(width: 36, height: 36)
                        .nowPlayingCircle(selected: feeling == .like)
                        // The circle stays 36 pt; the target is 44 (S9).
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Like")
                .accessibilityValue(feeling == .like ? "On" : "Off")
                .accessibilityHint("Plays it and songs like it more often")
                .accessibilityIdentifier("nowPlayingSheet.like")
            }
            .foregroundStyle(.white)
            .padding(.top, 8)
            RadioProblem(radio: radio, model: model, player: player)
                .foregroundStyle(.white)
                .tint(.white)
                .padding(.top, 6)
        }
    }

    /// Stars for a generated take (a take server recording), to rate it
    /// while it plays.
    @ViewBuilder private func rating(_ current: TakePlayer.Loaded) -> some View {
        if !player.isComparing, let trackId = current.trackId,
           let recording = model.track(trackId)?.recordings.first(where: { $0.id == current.id }),
           recording.kind == .generated {
            HStack {
                ForgeRating("Rate this take", value: Int(recording.stars), identifier: "nowPlayingSheet.rating") { n in
                    Task { _ = await model.rate(recording, of: trackId, stars: n ?? 0) }
                }
                Spacer()
            }
            .padding(.top, 6)
        }
    }

    private var transport: some View {
        HStack {
            TransportButton(systemImage: skipSymbol("gobackward", player.skipBack), size: 22,
                            label: "Back \(Int(player.skipBack)) seconds",
                            identifier: "nowPlayingSheet.skipBack") { player.skipBackward() }
            Spacer()
            TransportButton(systemImage: "backward.fill", size: 30, label: "Previous",
                            identifier: "nowPlayingSheet.previous") { player.previous() }
            Spacer()
            TransportButton(systemImage: player.isPlaying ? "pause.fill" : "play.fill", size: 46,
                            label: player.isPlaying ? "Pause" : "Play",
                            identifier: "nowPlayingSheet.playPause") { player.toggle() }
            Spacer()
            TransportButton(systemImage: "forward.fill", size: 30, label: "Next",
                            identifier: "nowPlayingSheet.next") { player.next() }
                .disabled(!player.hasNext)
            Spacer()
            TransportButton(systemImage: skipSymbol("goforward", player.skipForward), size: 22,
                            label: "Forward \(Int(player.skipForward)) seconds",
                            identifier: "nowPlayingSheet.skipForward") { player.skipAhead() }
        }
        .padding(.vertical, 18)
        // The song asked for, loading while this one plays on.
        .overlay(alignment: .bottom) {
            if let next = player.switching {
                HStack(spacing: 6) {
                    ProgressView().controlSize(.mini)
                    Text("Loading \(next.song)…").lineLimit(1)
                }
                .font(.caption)
                .foregroundStyle(.white.opacity(0.75))
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("nowPlayingSheet.loading")
                .transition(.opacity)
            }
        }
    }

    private var abSwitch: some View {
        HStack(spacing: 24) {
            ForEach([TakePlayer.Side.a, .b], id: \.self) { side in
                Button { player.hear(side) } label: {
                    Text(side == .a ? "A" : "B")
                        .font(.largeTitle.bold())
                        .frame(width: 72, height: 72)
                }
                .buttonStyle(.forgeChoice(isSelected: player.active == side, shape: .circle))
                .accessibilityLabel(side == .a ? "Hear A" : "Hear B")
                .accessibilityIdentifier(side == .a ? "nowPlayingSheet.a" : "nowPlayingSheet.b")
            }
            TransportButton(systemImage: player.isPlaying ? "pause.fill" : "play.fill", size: 46,
                            label: player.isPlaying ? "Pause" : "Play",
                            identifier: "nowPlayingSheet.playPause") { player.toggle() }
        }
        .padding(.vertical, 14)
    }

    private func bottomBar(_ current: TakePlayer.Loaded) -> some View {
        let hasLyrics = current.lyrics.map { !lyricLines(lyrics: $0).isEmpty } ?? false
        return HStack {
            Button {
                withAnimation(SoundscapeMotion.spring(reduced: reduceMotion)) { showingLyrics.toggle() }
            } label: {
                Image(systemName: showingLyrics ? "quote.bubble.fill" : "quote.bubble")
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .disabled(!hasLyrics)
            .opacity(hasLyrics ? 1 : 0.35)
            .accessibilityLabel("Lyrics")
            .accessibilityValue(showingLyrics ? "Showing" : "Hidden")
            .accessibilityIdentifier("nowPlayingSheet.lyrics")
            Spacer()
            AirPlayButton()
                .frame(width: 44, height: 44)
                .accessibilityIdentifier("nowPlayingSheet.airPlay")
            Spacer()
            Button { showingQueue = true } label: {
                Image(systemName: "list.bullet")
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .accessibilityLabel("Up Next")
            .accessibilityIdentifier("nowPlayingSheet.queue")
        }
        .font(.title3)
        .foregroundStyle(.white.opacity(0.8))
    }

    /// Lyrics fade out at the top and bottom rather than being cut.
    private var fadeEdges: some View {
        LinearGradient(
            stops: [.init(color: .clear, location: 0), .init(color: .black, location: 0.06),
                    .init(color: .black, location: 0.9), .init(color: .clear, location: 1)],
            startPoint: .top, endPoint: .bottom
        )
    }

    private var sleepNote: String? {
        if player.sleepAtEndOfSong { return "Pausing at the end of this song" }
        guard let at = player.sleepAt else { return nil }
        return "Pausing at \(at.formatted(date: .omitted, time: .shortened))"
    }
}

/// The player's backdrop: the artwork's colours top to bottom, the artwork
/// itself blurred very large over them, and a darker foot so the controls
/// always read. Live radio's player uses it too, from the station's logo.
struct NowPlayingBackground: View {
    /// The picture the colours come from.
    struct Cover: Equatable {
        let id: String
        let title: String
        let url: String?
    }

    let palette: ArtworkPalette
    let cover: Cover?
    /// Music is playing: the blurred cover drifts, very slowly (S8). It
    /// rests where it is when paused, and never moves under Reduce Motion
    /// or Low Power Mode.
    var moving = false

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// When the drift started, less any time it spent resting, so a pause
    /// holds it in place and playing again carries on from there.
    @State private var driftStart = Date()
    @State private var heldAt: TimeInterval = 0
    @State private var lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled

    private var drifts: Bool {
        moving && !reduceMotion && !lowPower
    }

    var body: some View {
        ZStack {
            LinearGradient(colors: [palette.top.color, palette.bottom.color], startPoint: .top, endPoint: .bottom)
            // Covers without a picture drift too, as their stand-in.
            if let current = cover {
                GeometryReader { proxy in
                    // 30 frames a second is plenty for something this slow.
                    TimelineView(.animation(minimumInterval: 1.0 / 30, paused: !drifts)) { context in
                        let t = drifts ? context.date.timeIntervalSince(driftStart) : heldAt
                        Artwork(title: current.title, url: current.url, size: max(proxy.size.height, 1))
                            .frame(width: proxy.size.width, height: proxy.size.height)
                            .blur(radius: 80)
                            // Fainter over a bright cover, so text keeps 4.5:1
                            // over the composite (ArtworkPalette.fitted).
                            .opacity(palette.artworkOpacity)
                            .modifier(Drift(t: t, size: proxy.size))
                    }
                }
                .clipped()
                .id(current.id)
                .transition(.opacity)
            }
            LinearGradient(colors: [.clear, .black.opacity(0.45)], startPoint: .center, endPoint: .bottom)
        }
        // The cover behind changes with the song, on the same timing.
        .animation(SoundscapeMotion.songChange, value: cover?.id)
        .ignoresSafeArea()
        .accessibilityHidden(true)
        .onChange(of: drifts) { _, now in
            if now {
                driftStart = Date().addingTimeInterval(-heldAt)
            } else {
                heldAt = Date().timeIntervalSince(driftStart)
            }
        }
        // Posted on a background queue, so hop to the main one.
        .onReceive(
            NotificationCenter.default.publisher(for: .NSProcessInfoPowerStateDidChange)
                .receive(on: DispatchQueue.main)
        ) { _ in
            lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled
        }
    }

    /// Where the cover sits `t` seconds into its drift: a few per cent
    /// off centre, a few degrees turned and a little larger or smaller, on
    /// slow periods that don't line up (about a minute each), so it never
    /// visibly repeats. Always enlarged enough that no edge shows.
    private struct Drift: ViewModifier {
        let t: TimeInterval
        let size: CGSize

        func body(content: Content) -> some View {
            let turn = 2 * Double.pi
            content
                // Big and slow enough to see the colours wander under the
                // blur, never fast enough to pull the eye off the title.
                .scaleEffect(1.35 + 0.1 * sin(t * turn / 23))
                .rotationEffect(.degrees(12 * sin(t * turn / 37)))
                .offset(x: 0.1 * size.width * sin(t * turn / 19),
                        y: 0.08 * size.height * cos(t * turn / 29))
        }
    }
}

/// The position as a thin bar that thickens under a finger, the time played
/// on the left and the time left on the right. VoiceOver adjusts it ten
/// seconds at a time.
private struct NowPlayingScrubber: View {
    let player: TakePlayer
    @State private var dragging: Double?
    @State private var released = 0
    /// The right-hand time shows the song's length instead of the time
    /// left; tapping it flips between the two, and the choice is kept.
    @AppStorage("soundscape.nowPlaying.showsLength") private var showsLength = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var duration: Double { max(player.duration, 1) }
    private var shown: Double { min(dragging ?? player.time, duration) }

    var body: some View {
        VStack(spacing: 6) {
            GeometryReader { proxy in
                let width = max(proxy.size.width, 1)
                ZStack(alignment: .leading) {
                    Capsule().fill(.white.opacity(0.22))
                    Capsule()
                        .fill(.white.opacity(dragging == nil ? 0.75 : 1))
                        .frame(width: width * shown / duration)
                }
                .frame(height: dragging == nil ? 6 : 12)
                .frame(maxHeight: .infinity)
                .contentShape(Rectangle())
                .gesture(
                    DragGesture(minimumDistance: 0)
                        .onChanged { drag in
                            let fraction = min(max(drag.location.x / width, 0), 1)
                            if dragging == nil {
                                // Touch feedback, faster than ForgeMotion's kinds on
                                // purpose (as ForgeUI's own press styles); off under
                                // Reduce Motion.
                                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.15)) {
                                    dragging = fraction * duration
                                }
                            } else {
                                dragging = fraction * duration
                            }
                        }
                        .onEnded { _ in
                            if let to = dragging {
                                player.seek(to: to)
                                released += 1
                            }
                            withForgeAnimation(.quick, reduceMotion: reduceMotion) { dragging = nil }
                        }
                )
            }
            .frame(height: 20)
            HStack {
                Text(TakeFormat.time(shown))
                Spacer()
                Button {
                    withForgeAnimation(.quick, reduceMotion: reduceMotion) { showsLength.toggle() }
                } label: {
                    Text(showsLength
                         ? TakeFormat.time(player.duration)
                         : "-" + TakeFormat.time(max(player.duration - shown, 0)))
                        .contentTransition(.numericText())
                        .padding(.vertical, 6)
                        .padding(.leading, 16)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .padding(.vertical, -6)
                .accessibilityIdentifier("nowPlayingSheet.timeFlip")
            }
            .font(.caption.monospacedDigit())
            .foregroundStyle(.white.opacity(dragging == nil ? 0.6 : 0.9))
            .accessibilityHidden(true)
        }
        // Letting go of the position taps once, where the song now is.
        .sensoryFeedback(.impact(weight: .light), trigger: released)
        .accessibilityElement()
        .accessibilityLabel("Position")
        .accessibilityValue("\(TakeFormat.time(shown)) of \(TakeFormat.time(player.duration))")
        // The time flip is a visual preference (VoiceOver always hears both
        // times in the value above), offered as an action on the position
        // so it is reachable without exposing a second element.
        .accessibilityAction(named: showsLength ? "Show Time Left" : "Show Song Length") {
            showsLength.toggle()
        }
        .accessibilityAdjustableAction { direction in
            switch direction {
            case .increment: player.skipAhead()
            case .decrement: player.skipBackward()
            @unknown default: break
            }
        }
        .accessibilityIdentifier("nowPlayingSheet.position")
    }
}

/// A large transport glyph with no circle, that dims and shrinks a little
/// while pressed, and bounces when tapped.
private struct TransportButton: View {
    let systemImage: String
    let size: CGFloat
    let label: String
    let identifier: String
    let action: () -> Void

    @ScaledMetric private var scale: CGFloat = 1
    @State private var taps = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button {
            taps += 1
            action()
        } label: {
            Image(systemName: systemImage)
                .font(.system(size: size * min(scale, 1.4)))
                .contentTransition(.symbolEffect(.replace))
                .symbolEffect(.bounce, value: reduceMotion ? 0 : taps)
                .frame(width: size * 1.8, height: size * 1.6)
                .contentShape(Rectangle())
        }
        .buttonStyle(TransportPress())
        .foregroundStyle(.white)
        .accessibilityLabel(label)
        .accessibilityIdentifier(identifier)
    }
}

private struct TransportPress: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        TransportPressBody(configuration: configuration)
    }
}

/// Touch feedback: dims and shows a faint disc, and shrinks a little unless
/// Reduce Motion is on (the fade stays: it isn't movement). 0.15 s, faster
/// than ForgeMotion's kinds on purpose, as ForgeUI's own press styles.
private struct TransportPressBody: View {
    let configuration: ButtonStyleConfiguration
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(AmbientLightingController.self) private var lighting: AmbientLightingController?

    var body: some View {
        configuration.label
            .opacity(configuration.isPressed ? 0.6 : 1)
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.9 : 1)
            .background {
                // Pressed is Level 2: the disc takes the song's glow colour.
                Circle()
                    .fill((lighting?.palette.glow.color ?? .white).opacity(configuration.isPressed ? 0.2 : 0))
            }
            .animation(.easeOut(duration: 0.15), value: configuration.isPressed)
    }
}

/// The system volume slider, which also follows the phone's volume buttons.
private struct VolumeSlider: View {
    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "speaker.fill")
            SystemVolume()
                .frame(height: 34)
            Image(systemName: "speaker.wave.3.fill")
        }
        .font(.caption)
        .foregroundStyle(.white.opacity(0.6))
        .accessibilityElement(children: .contain)
    }
}

private struct SystemVolume: UIViewRepresentable {
    func makeUIView(context: Context) -> MPVolumeView {
        let view = MPVolumeView(frame: .zero)
        view.tintColor = .white
        view.accessibilityIdentifier = "nowPlayingSheet.volume"
        return view
    }

    func updateUIView(_ view: MPVolumeView, context: Context) {}
}

/// AirPlay and Bluetooth: where the sound goes.
private struct AirPlayButton: UIViewRepresentable {
    func makeUIView(context: Context) -> AVRoutePickerView {
        let view = AVRoutePickerView()
        view.tintColor = UIColor.white.withAlphaComponent(0.8)
        view.activeTintColor = .white
        view.prioritizesVideoDevices = false
        return view
    }

    func updateUIView(_ view: AVRoutePickerView, context: Context) {}
}

/// Up Next: shuffle and repeat, then the songs to come; tap one to play it
/// now, swipe or hold to take it out (with Undo), and Save as Playlist.
private struct QueueSheet: View {
    let model: ListenModel
    let player: TakePlayer
    @Environment(\.dismiss) private var dismiss
    @State private var naming = false

    var body: some View {
        NavigationStack {
            List {
                Section {
                    HStack(spacing: 12) {
                        Button { player.toggleShuffle() } label: {
                            Label("Shuffle", systemImage: "shuffle")
                                .frame(maxWidth: .infinity, minHeight: 36)
                        }
                        .buttonStyle(.forgeChoice(isSelected: player.shuffle, shape: .tile))
                        .accessibilityIdentifier("nowPlayingSheet.shuffle")
                        Button { player.cycleRepeat() } label: {
                            Label(Self.repeatTitle(player.repeatMode),
                                  systemImage: player.repeatMode == .one ? "repeat.1" : "repeat")
                                .frame(maxWidth: .infinity, minHeight: 36)
                        }
                        .buttonStyle(.forgeChoice(isSelected: player.repeatMode != .off, shape: .tile))
                        .accessibilityLabel("Repeat")
                        .accessibilityValue(Self.repeatName(player.repeatMode))
                        .accessibilityIdentifier("nowPlayingSheet.repeat")
                    }
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0))
                }
                if let current = player.current {
                    Section("Playing") {
                        QueueRow(title: current.song, subtitle: current.artist ?? current.label,
                                 artworkUrl: current.artworkUrl, mark: player.isPlaying)
                    }
                }
                Section("Up Next") {
                    let upcoming = player.upcoming
                    if upcoming.isEmpty {
                        // Said in the list, not only by the section's title,
                        // so VoiceOver reads why it's empty and what fills it (S13).
                        Text("Nothing up next. Play Next and Add to Queue on any song put it here.")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .accessibilityIdentifier("upNext.empty")
                    }
                    ForEach(Array(upcoming.enumerated()), id: \.element.id) { offset, entry in
                        Button {
                            player.jump(to: entry.position)
                        } label: {
                            QueueRow(title: entry.track.title, subtitle: entry.track.artist,
                                     artworkUrl: entry.track.artworkUrl, mark: nil)
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("upNext.song")
                        // Held still, a long press opens this menu; moved,
                        // it lifts the row into the drag (`onMove`).
                        .forgeRowActions {
                            Button("Remove", systemImage: "minus.circle", role: .destructive) {
                                remove(entry)
                            }
                            .accessibilityIdentifier("upNext.remove")
                        }
                        .accessibilityActions {
                            if offset > 0 {
                                Button("Move Up") { move(offset, to: offset - 1) }
                            }
                            if offset + 1 < upcoming.count {
                                Button("Move Down") { move(offset, to: offset + 1) }
                            }
                        }
                    }
                    .onMove { source, destination in
                        // `destination` counts the rows before the move, so
                        // a row dragged down lands one above it.
                        guard source.count == 1, let from = source.first else { return }
                        move(from, to: destination > from ? destination - 1 : destination, announce: false)
                    }
                }
            }
            .navigationTitle("Up Next")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Save as Playlist", systemImage: "text.badge.plus") { naming = true }
                        .disabled(player.queuedInOrder.isEmpty)
                        .accessibilityIdentifier("upNext.saveAsPlaylist")
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("upNext.done")
                }
            }
            .forgeRename("Save as Playlist", isPresented: $naming, name: "", id: "queuePlaylistName",
                         message: "Every song in the queue, in the order it plays. Songs from Jamendo join your library.",
                         confirmTitle: "Save") { name in
                _ = try await model.saveQueue(player.queuedInOrder, as: name)
            }
            .soundscapeBanner(model: model, player: player)
        }
        .forgeFeedback(model.feedback)
        .presentationDetents([.medium, .large])
        // Layered: the player stays visible, and usable, under the queue
        // while it is half raised.
        .presentationBackgroundInteraction(.enabled(upThrough: .medium))
        .soundscapeOverlay()
        .presentationDragIndicator(.visible)
    }

    /// Moves the Up Next row at `from` to `to` (both rows of Up Next).
    /// VoiceOver's Move Up and Move Down then say where the song is now; a
    /// drag needs no words, the row is where it was dropped.
    private func move(_ from: Int, to: Int, announce: Bool = true) {
        let upcoming = player.upcoming
        guard from != to, upcoming.indices.contains(from), upcoming.indices.contains(to) else { return }
        player.move(from: upcoming[from].position, to: upcoming[to].position)
        if announce {
            AccessibilityNotification.Announcement(
                "\(upcoming[from].track.title), \(to + 1) of \(upcoming.count) in Up Next"
            ).post()
        }
    }

    private func remove(_ entry: QueueEntry) {
        if let index = player.remove(at: entry.position) {
            model.banner = .undo(
                "Removed “\(entry.track.title)” from Up Next",
                action: .queue(index: index, position: entry.position),
                identifier: "undo.queue"
            )
        }
    }

    static func repeatTitle(_ mode: RepeatMode) -> String {
        switch mode {
        case .off, .all: return "Repeat"
        case .one: return "Repeat One"
        }
    }

    static func repeatName(_ mode: RepeatMode) -> String {
        switch mode {
        case .off: return "Off"
        case .all: return "All"
        case .one: return "One"
        }
    }
}

private struct QueueRow: View {
    let title: String
    let subtitle: String
    let artworkUrl: String?
    /// The song playing carries the playing mark: moving while it plays,
    /// still while paused. Nil for the songs after it.
    let mark: Bool?

    var body: some View {
        HStack(spacing: 12) {
            Artwork(title: title, url: artworkUrl, size: SoundscapeMetrics.rowArtwork)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.body).foregroundStyle(.primary).rowTitleLines()
                Text(subtitle).font(.subheadline).foregroundStyle(.secondary).rowDetailLines()
            }
            Spacer(minLength: 0)
            if let mark {
                PlayingMark(playing: mark)
            }
        }
        .contentShape(Rectangle())
        // One element: the playing song's row isn't a button, so without
        // this VoiceOver stopped on its title and artist apart (S13).
        .accessibilityElement(children: .combine)
    }
}

extension String {
    /// Nil for an empty string.
    var nonEmpty: String? { isEmpty ? nil : self }
}
#endif
