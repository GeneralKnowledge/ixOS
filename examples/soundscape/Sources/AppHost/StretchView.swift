#if os(iOS)
@preconcurrency import SoundscapeFFI
import ForgeUI
import SwiftUI

/// Stretch, from Now Playing's More menu (docs/stretch.md): the song
/// playing slowed down by up to 10,000 times into ambient sound, with how
/// much, its texture, and where in the song it is.
struct StretchView: View {
    /// The song Now Playing shows, offered for stretching.
    let song: TakePlayer.Loaded
    /// How long the song is, when the music player knows.
    let songSeconds: Double
    let music: TakePlayer
    let live: LivePlayer
    @Environment(StretchPlayer.self) private var stretch
    @Environment(BeatsPlayer.self) private var beats
    @Environment(\.dismiss) private var dismiss
    @State private var experiencing = false
    /// Where the position slider is while it is dragged.
    @State private var dragging: Double?

    private let factors = stretchFactors()
    private let textures = stretchTextures()

    /// Whether this sheet's song is the one stretching now.
    private var isThisSong: Bool {
        stretch.isActive && stretch.song?.id == song.id
    }

    var body: some View {
        @Bindable var stretch = stretch
        NavigationStack {
            Form {
                Section {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(song.song).font(.headline)
                        if let artist = song.artist {
                            Text(artist).foregroundStyle(.secondary)
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
                if let failure = stretch.failure, stretch.song?.id == song.id {
                    Section { Text(failure).forgeForeground(.danger) }
                }
                if isThisSong { playing }
                Section {
                    Picker("Stretch", selection: $stretch.settings.factor) {
                        ForEach(factors, id: \.factor) { choice in
                            Text(choice.label).tag(choice.factor)
                        }
                    }
                    .accessibilityIdentifier("stretch.factor")
                    Toggle("Loop for Ever", isOn: $stretch.settings.loopAtEnd)
                        .accessibilityIdentifier("stretch.loop")
                } footer: {
                    Text(lengthNote)
                }
                Section {
                    Picker("Texture", selection: $stretch.settings.windowSeconds) {
                        ForEach(textures, id: \.windowSeconds) { texture in
                            Text(texture.label).tag(texture.windowSeconds)
                        }
                    }
                    .pickerStyle(.segmented)
                    .accessibilityIdentifier("stretch.texture")
                    Picker("Sound", selection: $stretch.settings.method) {
                        Text("Crisp").tag(StretchMethod.bands)
                        Text("Soft").tag(StretchMethod.single)
                    }
                    .pickerStyle(.segmented)
                    .accessibilityIdentifier("stretch.method")
                } header: {
                    Text("Texture")
                } footer: {
                    Text(stretch.settings.method == .bands
                         ? "Crisp splits the sound into bands, so cymbals and voices stay clear (NessStretch). Longer textures blur more."
                         : "Soft blurs every frequency alike (PaulStretch). Longer textures blur more.")
                }
                if !isThisSong {
                    Section {
                        Button {
                            Task { await stretch.play(song, music: music, live: live) }
                        } label: {
                            Label("Start Stretching", systemImage: "waveform.path")
                        }
                        .accessibilityIdentifier("stretch.start")
                    } footer: {
                        Text("The song is fetched first when it isn't downloaded. Music pauses while it plays.")
                    }
                }
            }
            .navigationTitle("Stretch")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("stretch.done")
                }
            }
        }
        .presentationDetents([.large])
        .fullScreenCover(isPresented: $experiencing) {
            ExperienceView().environment(stretch).environment(beats)
        }
    }

    /// Play, pause and stop, and where the stretch is in the song.
    @ViewBuilder private var playing: some View {
        Section {
            if stretch.phase == .preparing {
                HStack {
                    ProgressView()
                    Text("Getting the song ready…").foregroundStyle(.secondary)
                }
            } else {
                let length = max(stretch.songLength, 0.1)
                VStack(alignment: .leading, spacing: 4) {
                    Slider(
                        value: Binding(
                            get: { dragging ?? min(stretch.songPosition, length) },
                            set: { dragging = $0 }
                        ),
                        in: 0...length,
                        onEditingChanged: { editing in
                            if !editing, let target = dragging {
                                stretch.seek(to: target)
                                dragging = nil
                            }
                        }
                    )
                    .accessibilityLabel("Place in the song")
                    .accessibilityValue("\(clock(dragging ?? stretch.songPosition)) of \(clock(stretch.songLength))")
                    .accessibilityIdentifier("stretch.position")
                    HStack {
                        Text("\(clock(dragging ?? stretch.songPosition)) of \(clock(stretch.songLength)) into the song")
                        Spacer()
                        Text("Listening \(stretchedLength(songSeconds: stretch.listened, factor: 1))")
                    }
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                }
            }
            HStack(spacing: 16) {
                Button {
                    stretch.toggle()
                } label: {
                    Label(stretch.isPlaying ? "Pause" : "Play",
                          systemImage: stretch.isPlaying ? "pause.fill" : "play.fill")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(stretch.phase == .preparing)
                .accessibilityIdentifier("stretch.playPause")
                Button(role: .destructive) {
                    stretch.stop()
                } label: {
                    Label("Stop", systemImage: "stop.fill")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .accessibilityIdentifier("stretch.stop")
            }
            .labelStyle(.titleAndIcon)
            Button {
                experiencing = true
            } label: {
                Label("Experience", systemImage: "sparkles")
            }
            .accessibilityIdentifier("stretch.experience")
            if stretch.phase == .ended {
                Text("The stretch reached the end of the song.")
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var lengthNote: String {
        let seconds = stretch.songLength > 0 && isThisSong ? stretch.songLength : songSeconds
        guard seconds > 0 else { return "How many times longer the song lasts." }
        let label = factors.first { $0.factor == stretch.settings.factor }?.label ?? ""
        return "At \(label) this song lasts about \(stretchedLength(songSeconds: seconds, factor: stretch.settings.factor))."
    }

    private func clock(_ seconds: Double) -> String {
        let whole = Int(max(seconds, 0))
        return String(format: "%d:%02d", whole / 60, whole % 60)
    }
}
#endif
