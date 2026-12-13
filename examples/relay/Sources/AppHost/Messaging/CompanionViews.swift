@preconcurrency import RelayFFI
import ForgeAppKit
import ForgeUI
import SwiftUI

/// The companion: a listening session the person starts, in which the
/// assistant's model follows the conversation, answers when spoken to (by
/// name, the Talk to It button, or a quick follow-up question), now and
/// then says something of its own, and stops the moment it is talked over.
struct CompanionView: View {
    let model: CompanionModel
    let assistant: AssistantModel
    @State private var typed = ""
    @State private var name = ""
    @State private var showingEngines = false

    var body: some View {
        List {
            Section {
                sessionControls
                Picker("Mode", selection: modeBinding) {
                    Text("Hanging Out").tag(CompanionMode.hangingOut)
                    Text("Listening").tag(CompanionMode.listening)
                    Text("Working").tag(CompanionMode.working)
                    Text("Quiet").tag(CompanionMode.quiet)
                }
                .accessibilityIdentifier("companion.mode")
                TextField("Name it answers to", text: $name)
                    .onSubmit { model.setName(name) }
                    .accessibilityIdentifier("companion.name")
                Button("Engine: \(assistant.engine?.name ?? "none")", systemImage: "cpu") {
                    showingEngines = true
                }
                .accessibilityIdentifier("companion.engines")
            } footer: {
                Text(modeExplanation)
            }

            if let paused = model.snapshot.paused {
                Section {
                    Label(paused, systemImage: "pause.circle")
                        .forgeForeground(.warning)
                        .accessibilityIdentifier("companion.paused")
                }
            }
            if let error = model.error {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .forgeForeground(.danger)
                        .accessibilityIdentifier("companion.error")
                }
            }

            Section("Summary") {
                Text(model.snapshot.summary.isEmpty ? "Nothing yet." : model.snapshot.summary)
                    .accessibilityIdentifier("companion.summary")
                Button("Open Summary Page", systemImage: "doc.richtext") { model.openSummary() }
                    .accessibilityIdentifier("companion.openSummary")
            }

            Section("Conversation") {
                if model.snapshot.transcript.isEmpty {
                    Text(model.isOn ? "Listening…" : "Start a session and talk.")
                        .forgeForeground(.neutral)
                }
                ForEach(Array(model.snapshot.transcript.enumerated()), id: \.offset) { _, line in
                    CompanionLineRow(line: line)
                }
                if !model.hearing.isEmpty {
                    Text(model.hearing)
                        .italic()
                        .forgeForeground(.neutral)
                        .accessibilityIdentifier("companion.hearing")
                }
            }

            Section {
                TextField("Say something", text: $typed)
                    .onSubmit(sendTyped)
                    .disabled(!model.isOn)
                    .accessibilityIdentifier("companion.composer")
                Button("Send", systemImage: "arrow.up.circle", action: sendTyped)
                    .disabled(!model.isOn || typed.isEmpty)
                    .accessibilityIdentifier("companion.send")
            } footer: {
                Text(
                    model.hasVoice
                        ? (model.recognitionOnDevice
                            ? "What is said is turned into text on this iPhone."
                            : "Speech recognition sends audio to Apple to turn it into text.")
                        : "This build has no voice for the companion: type what you would say.")
            }

            if !model.notes.isEmpty {
                Section("Notes") {
                    ForEach(Array(model.notes.enumerated()), id: \.offset) { _, note in
                        Text(note)
                    }
                }
            }
        }
        .navigationTitle("Companion")
        .onAppear {
            name = model.snapshot.name
            model.refresh()
        }
        .sheet(isPresented: $showingEngines) {
            NavigationStack { EngineSettingsView(model: assistant) }
        }
        .sheet(item: workspaceBinding) { page in
            NavigationStack { WorkspaceSheet(model: model, page: page) }
        }
    }

    @ViewBuilder
    private var sessionControls: some View {
        if model.isOn {
            Button("Stop", systemImage: "stop.circle.fill", role: .destructive) { model.stop() }
                .accessibilityIdentifier("companion.stop")
            Button(
                model.addressNext ? "It will answer your next line" : "Talk to It",
                systemImage: "person.wave.2"
            ) {
                model.addressNext.toggle()
            }
            .accessibilityIdentifier("companion.talkToIt")
            if model.snapshot.turnActive {
                Label(model.snapshot.writing ? "Thinking…" : "Speaking…", systemImage: "waveform")
                    .forgeForeground(.accent)
                    .accessibilityIdentifier("companion.turn")
            }
        } else {
            if model.starting {
                ProgressView("Starting the microphone…")
                    .accessibilityIdentifier("companion.starting")
            } else {
                Button("Start Listening", systemImage: "mic.circle.fill") {
                    model.start(mode: model.snapshot.mode)
                }
                .accessibilityIdentifier("companion.start")
            }
        }
    }

    private var modeBinding: Binding<CompanionMode> {
        Binding(get: { model.snapshot.mode }, set: { model.setMode($0) })
    }

    private var workspaceBinding: Binding<WorkspacePage?> {
        Binding(get: { model.workspace }, set: { if $0 == nil { model.closeWorkspace() } })
    }

    private var modeExplanation: String {
        switch model.snapshot.mode {
        case .hangingOut: "Takes part: answers, and now and then says something of its own."
        case .listening: "Keeps the summary and answers only when spoken to."
        case .working: "Answers when spoken to and reports on tasks."
        case .quiet: "Never starts speaking; answers only when spoken to."
        }
    }

    private func sendTyped() {
        model.say(typed)
        typed = ""
    }
}

extension WorkspacePage: Identifiable {}

private struct CompanionLineRow: View {
    let line: CompanionLine

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(line.label)
                .font(.caption)
                .forgeForeground(line.speaker == .companion ? .accent : .neutral)
            Text(line.text + (line.cutOff ? " (cut off)" : ""))
                .italic(line.cutOff)
        }
        .accessibilityElement(children: .combine)
    }
}

/// Which engine answers in the Assistant and the companion, and the
/// laptop's server address. Rust says which can answer now and why not.
struct EngineSettingsView: View {
    let model: AssistantModel
    @State private var address = ""
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Form {
            Section {
                ForEach(model.engineOptions, id: \.id) { option in
                    Button {
                        model.select(engine: option.id)
                    } label: {
                        EngineRow(option: option)
                    }
                    .foregroundStyle(.primary)
                    .accessibilityIdentifier("engines.option.\(option.id)")
                }
            } footer: {
                if let paused = model.enginePaused {
                    Text(paused)
                } else {
                    Text("Engines on the GPU stand down while the phone is locked; the laptop takes over if it is set up.")
                }
            }
            Section {
                TextField("100.x.y.z:8642", text: $address)
                    #if os(iOS)
                        .textInputAutocapitalization(.never)
                        .keyboardType(.URL)
                    #endif
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("engines.laptopAddress")
                Button("Use Laptop", systemImage: "laptopcomputer") { model.setLaptop(address: address) }
                    .disabled(address.isEmpty)
                    .accessibilityIdentifier("engines.useLaptop")
                if model.laptopAddress != nil {
                    Button("Forget Laptop", systemImage: "trash", role: .destructive) {
                        address = ""
                        model.setLaptop(address: "")
                    }
                    .accessibilityIdentifier("engines.forgetLaptop")
                }
            } header: {
                Text("Laptop")
            } footer: {
                Text("The laptop's OpenAI-style model server over Tailscale. What you say goes to it.")
            }
        }
        .navigationTitle("Engines")
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button("Done") { dismiss() }
                    .accessibilityIdentifier("engines.done")
            }
        }
        .onAppear {
            model.refresh()
            address = model.laptopAddress ?? ""
        }
        .forgeAlert(failure: Bindable(model).actionError)
    }
}

private struct EngineRow: View {
    let option: EngineOption

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(option.name)
                Text(detail)
                    .font(.caption)
                    .forgeForeground(option.whyNot == nil ? .neutral : .warning)
            }
            Spacer()
            if option.selected {
                Image(systemName: "checkmark")
                    .forgeForeground(.accent)
                    .accessibilityLabel("Picked")
            }
        }
    }

    private var detail: String {
        let place = option.location == .laptop ? "Laptop" : (option.phoneGpu ? "iPhone GPU" : "iPhone")
        if let whyNot = option.whyNot { return "\(place). Can't answer now: \(whyNot)." }
        if option.effective && !option.selected { return "\(place). Answering for your pick." }
        return place
    }
}
