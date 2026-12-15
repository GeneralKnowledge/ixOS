@preconcurrency import ForgeFFI
import ForgeUI
import SwiftUI

/// Think It Through: Bonsai answers a question with a contract, a plan,
/// Python checks, fixes and other approaches, and shows (and can say) each
/// step while it does it (docs/think-it-through.md). Every technique has a
/// switch, so a run with it and one without can be compared.
struct ThinkItThroughView: View {
    @Bindable var model: ThinkItThroughModel
    @State private var showSettings = false

    var body: some View {
        List {
            if let error = model.error {
                Section {
                    Text(error).font(.footnote).forgeForeground(.danger)
                        .accessibilityIdentifier("think.error")
                }
            }
            questionSection
            if let snapshot = model.snapshot, !snapshot.steps.isEmpty || snapshot.running {
                statusSection(snapshot)
                stepsSection(snapshot)
                if let memory = snapshot.memory {
                    memorySection(memory)
                }
            }
            if let snapshot = model.snapshot, !snapshot.history.isEmpty {
                historySection(snapshot.history)
            }
        }
        .groupedList()
        .navigationTitle("Think It Through")
        .inlineNavigationTitle()
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button("Settings", systemImage: "slider.horizontal.3") { showSettings = true }
                    .accessibilityIdentifier("think.settings")
            }
        }
        .sheet(isPresented: $showSettings) {
            NavigationStack { ThinkItThroughSettings(model: model) }
        }
        .task { await model.follow() }
    }

    private var questionSection: some View {
        Section {
            Picker("Model", selection: $model.modelID) {
                ForEach(model.downloadedModels) { file in
                    Text(file.name).tag(file.id)
                }
                Text("Scripted (samples only)").tag(ThinkItThroughModel.scriptedID)
            }
            .disabled(model.isRunning)
            .accessibilityIdentifier("think.model")
            TextField("Ask a question", text: $model.question, axis: .vertical)
                .lineLimit(2...8)
                .disabled(model.isRunning)
                .accessibilityIdentifier("think.question")
            if model.isRunning {
                Button("Stop", systemImage: "stop.fill", role: .destructive) { model.stop() }
                    .accessibilityIdentifier("think.stop")
            } else {
                Button("Think It Through", systemImage: "brain") { model.ask() }
                    .disabled(model.question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.isScripted)
                    .accessibilityIdentifier("think.ask")
                Menu {
                    ForEach(model.samples, id: \.id) { sample in
                        Button(sample.title) { model.run(sample: sample) }
                            .accessibilityIdentifier("think.sample.\(sample.id)")
                    }
                } label: {
                    Label("Try a Sample", systemImage: "list.bullet.rectangle")
                }
                .accessibilityIdentifier("think.samples")
            }
        } footer: {
            Text(settingsLine)
        }
    }

    private var settingsLine: String {
        let s = model.settings
        var parts = ["Effort: \(s.effort.title)"]
        if s.useTools { parts.append("tools") }
        if s.thinking { parts.append("thinking") }
        if s.pythonChecks { parts.append("Python checks") }
        if s.narrate { parts.append("says each step") }
        if model.snapshot?.hasPython == false { parts.append("no Python in this build, so nothing is checked") }
        return parts.joined(separator: " · ")
    }

    private func statusSection(_ snapshot: ReasonerSnapshot) -> some View {
        Section {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                if snapshot.running {
                    ProgressView()
                }
                Text(snapshot.statusLine)
                    .font(.headline)
                    .accessibilityIdentifier("think.status")
            }
            if let kind = snapshot.kind, let effort = snapshot.effort {
                Text("\(kind.title) · \(effort.title): \(snapshot.effortWhy)")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("think.triage")
            }
            if snapshot.running, !snapshot.liveText.isEmpty {
                Text(snapshot.liveText.suffix(600))
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("think.live")
            }
            if let result = snapshot.result {
                resultView(result)
            }
        } header: {
            Text(snapshot.modelName.isEmpty ? "Now" : snapshot.modelName)
        }
    }

    private func resultView(_ result: ReasonerResult) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            if !result.answer.isEmpty {
                Text(result.answer)
                    .font(.body)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("think.answer")
            }
            Label(result.outcome.title, systemImage: result.outcome.symbol)
                .forgeForeground(result.outcome.tone)
                .accessibilityIdentifier("think.outcome")
            Text(result.explanation).font(.footnote).foregroundStyle(.secondary)
            if let right = result.matchesExpected {
                Label(right ? "Right: matches the sample's answer" : "Wrong: doesn't match the sample's answer",
                      systemImage: right ? "checkmark.circle" : "xmark.circle")
                    .font(.footnote)
                    .forgeForeground(right ? .success : .danger)
                    .accessibilityIdentifier("think.expected")
            }
            Text("\(result.modelCalls) model calls · about \(result.tokens) tokens · \(Self.seconds(result.totalMs))")
                .font(.caption)
                .foregroundStyle(.secondary)
            ShareLink(item: model.transcript()) {
                Label("Share Transcript", systemImage: "square.and.arrow.up")
            }
            .accessibilityIdentifier("think.share")
        }
    }

    private func stepsSection(_ snapshot: ReasonerSnapshot) -> some View {
        Section("What it did") {
            ForEach(snapshot.steps, id: \.index) { step in
                StepRow(step: step)
            }
        }
    }

    private func memorySection(_ memory: String) -> some View {
        Section {
            DisclosureGroup("Working memory") {
                Text(memory)
                    .font(.caption.monospaced())
                    .textSelection(.enabled)
            }
            .accessibilityIdentifier("think.memory")
        } footer: {
            Text("The small record the harness keeps and gives each new attempt instead of the whole history.")
        }
    }

    private func historySection(_ history: [ReasonerRunRecord]) -> some View {
        Section("Recent runs") {
            ForEach(Array(history.enumerated()), id: \.offset) { _, run in
                VStack(alignment: .leading, spacing: 2) {
                    Text(run.question).lineLimit(1)
                    Text(Self.recordLine(run))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .accessibilityIdentifier("think.history")
    }

    static func recordLine(_ run: ReasonerRunRecord) -> String {
        var parts = [run.outcome.title]
        if let right = run.matchesExpected { parts.append(right ? "right" : "wrong") }
        parts.append("\(run.modelCalls) calls")
        parts.append(seconds(run.totalMs))
        parts.append(run.settings)
        return parts.joined(separator: " · ")
    }

    static func seconds(_ ms: UInt64) -> String {
        String(format: "%.1f s", Double(ms) / 1000)
    }
}

/// One step: its sentence, how it went, and its detail to open.
private struct StepRow: View {
    let step: ReasonerStep
    @State private var open = false

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline) {
                Image(systemName: step.state.symbol)
                    .forgeForeground(step.state.tone)
                    .accessibilityHidden(true)
                Text(step.title)
                Spacer()
                if step.state != .running {
                    Text(ThinkItThroughView.seconds(step.durationMs))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            if open, !step.detail.isEmpty {
                Text(step.detail)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
        }
        .contentShape(Rectangle())
        .onTapGesture { open.toggle() }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(step.title), \(step.state.title)")
        .accessibilityHint(step.detail.isEmpty ? "" : "Double-tap to show the detail")
        .accessibilityAddTraits(step.detail.isEmpty ? [] : .isButton)
        .accessibilityIdentifier("think.step.\(step.index)")
    }
}

/// The switches.
struct ThinkItThroughSettings: View {
    @Bindable var model: ThinkItThroughModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let s = model.settings
        Form {
            Section {
                Picker("Effort", selection: Binding(
                    get: { s.effort }, set: { value in model.update { $0.effort = value } })) {
                    ForEach([ReasonerEffort.auto, .quick, .careful, .thorough], id: \.self) { effort in
                        Text(effort.title).tag(effort)
                    }
                }
                .accessibilityIdentifier("think.settings.effort")
            } footer: {
                Text("Auto reads the question: a short fact gets one pass, maths, code and logic get a plan and a check, and a failed check raises it to several approaches. The 1060 lab is measuring which of these help, so treat every default as a starting point.")
            }
            Section("Before answering") {
                toggle("Task contract", \.taskContract, id: "contract")
                toggle("Plan first", \.planFirst, id: "plan")
                toggle("Thinking", \.thinking, id: "thinking")
                if s.thinking {
                    Stepper("Thinking up to \(s.thinkingTokens) tokens",
                            value: Binding(get: { Int(s.thinkingTokens) },
                                           set: { value in model.update { $0.thinkingTokens = UInt32(value) } }),
                            in: 64...2048, step: 64)
                        .accessibilityIdentifier("think.settings.thinkingTokens")
                }
            }
            Section {
                toggle("Use the phone's tools", \.useTools, id: "tools")
            } footer: {
                Text("A calculator, the clock and time zone, where the phone is, and sunrise and sunset worked out from them, so Bonsai doesn't guess what the phone knows. Location is asked for the first time it's needed.")
            }
            Section("Checking") {
                toggle("Check in Python", \.pythonChecks, id: "checks")
                toggle("Working memory", \.workingMemory, id: "memory")
                toggle("Second opinion", \.secondOpinion, id: "secondOpinion")
            }
            Section {
                toggle("Say each step aloud", \.narrate, id: "narrate")
            } footer: {
                Text("The steps are always on screen; this also speaks them.")
            }
        }
        .navigationTitle("Settings")
        .inlineNavigationTitle()
        .disabled(model.isRunning)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button("Done") { dismiss() }
                    .accessibilityIdentifier("think.settings.done")
            }
        }
    }

    private func toggle(_ title: String, _ key: WritableKeyPath<ReasonerSettings, Bool>, id: String) -> some View {
        Toggle(title, isOn: Binding(
            get: { model.settings[keyPath: key] },
            set: { value in model.update { $0[keyPath: key] = value } }))
            .accessibilityIdentifier("think.settings.\(id)")
    }
}

extension ReasonerEffort {
    var title: String {
        switch self {
        case .auto: "Auto"
        case .quick: "Quick"
        case .careful: "Careful"
        case .thorough: "Thorough"
        }
    }
}

extension ReasonerTaskKind {
    var title: String {
        switch self {
        case .maths: "Maths"
        case .code: "Code"
        case .logic: "Logic"
        case .instructions: "Instructions"
        case .knowledge: "Fact"
        case .phone: "Here and now"
        case .general: "General"
        }
    }
}

extension ReasonerOutcome {
    var title: String {
        switch self {
        case .checked: "Checked in Python"
        case .fromPhone: "From the phone"
        case .agreed: "Attempts agree"
        case .unchecked: "Not checked"
        case .unsure: "Unsure"
        case .stopped: "Stopped"
        case .failed: "Failed"
        }
    }

    var symbol: String {
        switch self {
        case .checked: "checkmark.seal"
        case .fromPhone: "iphone"
        case .agreed: "person.2"
        case .unchecked: "questionmark.circle"
        case .unsure: "exclamationmark.triangle"
        case .stopped: "stop.circle"
        case .failed: "xmark.octagon"
        }
    }

    var tone: ForgeTone {
        switch self {
        case .checked, .fromPhone: .success
        case .agreed: .info
        case .unchecked: .neutral
        case .unsure, .stopped: .warning
        case .failed: .danger
        }
    }
}

extension ReasonerStepState {
    var title: String {
        switch self {
        case .running: "running"
        case .done: "done"
        case .passed: "passed"
        case .failed: "failed"
        case .skipped: "skipped"
        case .stopped: "stopped"
        }
    }

    var symbol: String {
        switch self {
        case .running: "ellipsis.circle"
        case .done: "checkmark.circle"
        case .passed: "checkmark.seal.fill"
        case .failed: "xmark.circle.fill"
        case .skipped: "minus.circle"
        case .stopped: "stop.circle"
        }
    }

    var tone: ForgeTone {
        switch self {
        case .running: .accent
        case .done: .neutral
        case .passed: .success
        case .failed: .danger
        case .skipped, .stopped: .warning
        }
    }
}
