import ForgeUI
import SwiftUI

/// The Background AI probe's screen: choose engines, start, lock the phone,
/// come back and read what answered.
struct BackgroundAiProbeView: View {
    @Bindable var model: BackgroundAiProbeModel

    var body: some View {
        List {
            Section {
                ForEach(ProbeEngine.allCases) { engine in
                    Toggle(engine.label, isOn: binding(engine))
                        .accessibilityIdentifier("probe.engine.\(engine.rawValue)")
                        .disabled(model.running)
                }
                TextField("Laptop address, e.g. 100.72.135.124:8642", text: $model.laptopAddress)
                    .noAutocapitalization()
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("probe.laptopAddress")
                    .disabled(model.running)
                Stepper("Every \(model.intervalSeconds) s", value: $model.intervalSeconds, in: 30...600, step: 30)
                    .accessibilityIdentifier("probe.interval")
                    .disabled(model.running)
            } header: {
                Text("Engines")
            } footer: {
                Text(
                    "Metal may crash the app when it runs in the background; a crash shows here as Killed on the next launch. Bonsai 4B must be downloaded in AI Lab."
                )
            }
            Section {
                if model.running {
                    Button("Stop Listening", role: .destructive) { model.stop() }
                        .accessibilityIdentifier("probe.stop")
                } else {
                    Button("Start Listening") { model.start() }
                        .accessibilityIdentifier("probe.start")
                }
                if let error = model.error {
                    Text(error).forgeForeground(.danger)
                }
            } footer: {
                Text(
                    "Start, then lock the phone for a few minutes. The microphone stays on (nothing is kept) so iOS keeps the app running, as during a real listening session."
                )
            }
            Section("Runs") {
                if model.records.isEmpty {
                    Text("Nothing yet.").foregroundStyle(.secondary)
                }
                ForEach(model.records) { record in
                    RecordRow(record: record)
                }
                if !model.records.isEmpty, !model.running {
                    Button("Clear", role: .destructive) { model.clear() }
                        .accessibilityIdentifier("probe.clear")
                }
            }
        }
        .navigationTitle("Background AI")
    }

    private func binding(_ engine: ProbeEngine) -> Binding<Bool> {
        Binding(
            get: { model.enabled.contains(engine) },
            set: { on in
                if on { model.enabled.insert(engine) } else { model.enabled.remove(engine) }
            })
    }
}

private struct RecordRow: View {
    let record: ProbeRecord

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(record.engine?.label ?? "Note").font(.headline)
                Spacer()
                if let tone {
                    Text(outcome).forgeForeground(tone)
                } else {
                    Text(outcome).foregroundStyle(.secondary)
                }
            }
            Text(
                "\(record.at.formatted(date: .omitted, time: .standard)) · \(record.background ? "background" : "foreground") · thermal \(record.thermal)"
                    + (record.engine == nil
                        ? ""
                        : " · \(record.tokens) tokens in \(record.seconds.formatted(.number.precision(.fractionLength(1)))) s")
            )
            .font(.caption)
            .foregroundStyle(.secondary)
            if !record.detail.isEmpty {
                Text(record.detail).font(.caption)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var outcome: String {
        switch record.outcome {
        case .running: "Running"
        case .answered: "Answered"
        case .failed: "Failed"
        case .killed: "Killed"
        case .note: ""
        }
    }

    private var tone: ForgeTone? {
        switch record.outcome {
        case .answered: .success
        case .failed, .killed: .danger
        default: nil
        }
    }
}
