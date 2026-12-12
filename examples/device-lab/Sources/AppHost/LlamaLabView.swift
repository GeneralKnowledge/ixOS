@preconcurrency import ForgeFFI
import SwiftUI
import ForgeUI

/// Download a GGUF model (Ternary-Bonsai-2) and open AI Lab on it, running
/// on the phone through llama.cpp and Metal.
struct LlamaLabView: View {
    @Bindable var model: LlamaLabModel

    var body: some View {
        List {
            ForEach(model.files) { file in
                fileSection(file)
            }
            laptopSection
            Section {
                LabeledContent("llama.cpp", value: model.backends)
                    .accessibilityIdentifier("llamaLab.backends")
                if let memory = model.availableMemory {
                    LabeledContent("Memory for this app", value: Format.memory(memory))
                }
                if let free = model.freeBytes {
                    LabeledContent("Storage for this app", value: Format.storage(UInt64(max(free, 0))))
                }
                if let load = model.lastLoadSeconds {
                    LabeledContent("Last model load", value: "\(Format.number(load, digits: 1)) s")
                }
                Picker("MTP drafting", selection: $model.mtpDrafts) {
                    Text("Off").tag(0)
                    Text("1 draft").tag(1)
                    Text("2 drafts").tag(2)
                }
                .accessibilityIdentifier("llamaLab.mtpDrafts")
                Picker("K/V cache", selection: $model.kvCache) {
                    ForEach(LlamaKvCache.allCases, id: \.self) { cache in
                        Text(cache.label).tag(cache)
                    }
                }
                .accessibilityIdentifier("llamaLab.kvCache")
                if let stats = model.mtpStats {
                    LabeledContent(
                        "Drafts accepted",
                        value: stats.drafted == 0
                            ? "none yet"
                            : "\(stats.accepted) of \(stats.drafted) (\(Format.percent(Double(stats.accepted) / Double(stats.drafted))))"
                    )
                    .accessibilityIdentifier("llamaLab.mtpAccepted")
                } else if model.mtpDrafts > 0, model.lastLoadSeconds != nil {
                    Text("The loaded model has no MTP layer, so it answers without drafts. Use the 9B with MTP.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            } header: {
                Text("This iPhone")
            } footer: {
                Text("The first answer after opening a model includes loading it, so its first-text time is longer. Keep Device Lab open while a model downloads. MTP drafting lets the model's predictor layer guess ahead; greedy answers stay the same, only the speed changes. A smaller K/V cache saves memory for long prompts but can change answers slightly; compare it with 16-bit using the same experiment. Changing either reloads the model.")
            }
        }
        .groupedList()
        .navigationTitle("Bonsai on iPhone")
        .inlineNavigationTitle()
        .task {
            while !Task.isCancelled {
                model.refresh()
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    /// A model served by the laptop (the 1060 lab's Bonsai server, or any
    /// OpenAI-style server), in the same AI Lab, for a side-by-side run.
    @ViewBuilder private var laptopSection: some View {
        Section {
            TextField("Address, such as 100.101.102.103:8099", text: $model.laptopAddress)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .keyboardType(.URL)
                .accessibilityLabel("Laptop server address")
                .accessibilityIdentifier("llamaLab.laptop.address")
            TextField("Model (blank: the server's own)", text: $model.laptopModelName)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .accessibilityLabel("Model on the laptop server")
                .accessibilityIdentifier("llamaLab.laptop.model")
            ForgeButton("Check Server", systemImage: "antenna.radiowaves.left.and.right") {
                await model.checkLaptop()
            }
            .disabled(!model.laptopAddressValid)
            .accessibilityIdentifier("llamaLab.laptop.check")
            switch model.laptopCheck {
            case .notChecked:
                EmptyView()
            case .checking:
                ProgressView("Asking the server")
            case .models(let names):
                Text(names.isEmpty ? "The server answered but lists no models." : "Models: \(names.joined(separator: ", "))")
                    .font(.footnote)
                    .accessibilityIdentifier("llamaLab.laptop.models")
            case .failed(let reason):
                Text(reason).font(.footnote).forgeForeground(.danger)
                    .accessibilityIdentifier("llamaLab.laptop.error")
            }
            if model.laptopAddressValid, let lab = model.laptopAiLab() {
                NavigationLink {
                    AiLabView(model: lab)
                } label: {
                    Label("Open in AI Lab", systemImage: "sparkles")
                }
                .accessibilityIdentifier("llamaLab.laptop.open")
            }
        } header: {
            Text("Model on the Laptop")
        } footer: {
            Text("Runs on the laptop's GPU, so it answers only while the laptop and its server are on. Addresses starting 100. are on Tailscale: turn Tailscale on for this phone too. Thinking is off, as for Bonsai on the phone.")
        }
    }

    @ViewBuilder private func fileSection(_ file: LlamaModelFile) -> some View {
        Section {
            switch model.state(file) {
            case .missing:
                Button("Download", systemImage: "arrow.down.circle") { model.download(file) }
                    .accessibilityIdentifier("llamaLab.download.\(file.id)")
            case .downloading(let fraction):
                ProgressView(value: fraction) {
                    Text("Downloading \(Format.percent(fraction))")
                }
                .progressViewStyle(.forge)
                .accessibilityIdentifier("llamaLab.progress.\(file.id)")
                Button("Cancel Download", role: .cancel) { model.cancel(file) }
                    .accessibilityIdentifier("llamaLab.cancel.\(file.id)")
            case .failed(let reason):
                Text(reason).font(.footnote).forgeForeground(.danger)
                Button("Try Again", systemImage: "arrow.clockwise") { model.download(file) }
                    .accessibilityIdentifier("llamaLab.download.\(file.id)")
            case .ready:
                NavigationLink {
                    AiLabView(model: model.lab(for: file))
                } label: {
                    Label("Open in AI Lab", systemImage: "sparkles")
                }
                .accessibilityIdentifier("llamaLab.open.\(file.id)")
                Button("Remove Model", systemImage: "trash", role: .destructive) { model.remove(file) }
                    .accessibilityIdentifier("llamaLab.remove.\(file.id)")
            }
        } header: {
            Text(file.name)
        } footer: {
            Text(file.note)
        }
    }
}
