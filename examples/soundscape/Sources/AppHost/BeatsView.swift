#if os(iOS)
@preconcurrency import SoundscapeFFI
import ForgeUI
import SwiftUI

/// Beats, from the Listen tab and Now Playing's More menu (docs/stretch.md):
/// two tones a few hertz apart, one in each ear, heard as one tone that
/// pulses. They play on their own or under whatever else is playing.
struct BeatsView: View {
    @Environment(BeatsPlayer.self) private var beats
    @Environment(StretchPlayer.self) private var stretch
    @Environment(\.dismiss) private var dismiss
    @State private var experiencing = false

    private let bases = beatBaseTones()
    private let speeds = beatSpeeds()

    var body: some View {
        @Bindable var beats = beats
        NavigationStack {
            Form {
                Section {
                    Button {
                        beats.toggle()
                    } label: {
                        Label(beats.isOn ? "Stop Beats" : "Play Beats",
                              systemImage: beats.isOn ? "stop.fill" : "play.fill")
                    }
                    .accessibilityIdentifier("beats.playStop")
                    Button {
                        experiencing = true
                    } label: {
                        Label("Experience", systemImage: "sparkles")
                    }
                    .accessibilityIdentifier("beats.experience")
                } footer: {
                    Text("Use headphones: each ear hears its own tone.")
                }
                if let failure = beats.failure {
                    Section { Text(failure).forgeForeground(.danger) }
                }
                Section("Tone") {
                    Picker("Base Tone", selection: $beats.settings.baseHz) {
                        ForEach(bases, id: \.hz) { choice in
                            Text(choice.label).tag(choice.hz)
                        }
                    }
                    .accessibilityIdentifier("beats.base")
                    Picker("Beat", selection: $beats.settings.beatHz) {
                        ForEach(speeds, id: \.hz) { choice in
                            Text(choice.label).tag(choice.hz)
                        }
                    }
                    .accessibilityIdentifier("beats.beat")
                }
                Section {
                    Slider(value: $beats.settings.level, in: 0...0.6) {
                        Text("Volume")
                    } minimumValueLabel: {
                        Image(systemName: "speaker.fill")
                    } maximumValueLabel: {
                        Image(systemName: "speaker.wave.3.fill")
                    }
                    .accessibilityLabel("Beats volume")
                    .accessibilityIdentifier("beats.level")
                } header: {
                    Text("Volume")
                } footer: {
                    Text("Left: \(hz(beats.settings.baseHz)). Right: \(hz(beats.settings.baseHz + beats.settings.beatHz)). Changes glide, so you can adjust them while they play.")
                }
            }
            .navigationTitle("Beats")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("beats.done")
                }
            }
        }
        .presentationDetents([.medium, .large])
        .fullScreenCover(isPresented: $experiencing) {
            ExperienceView().environment(stretch).environment(beats)
        }
    }

    private func hz(_ value: Double) -> String {
        value.rounded() == value ? "\(Int(value)) Hz" : String(format: "%.1f Hz", value)
    }
}
#endif
