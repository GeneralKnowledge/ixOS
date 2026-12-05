@preconcurrency import ForgeFFI
import ForgeUI
import SwiftUI
import UIKit

/// Talk: speak to Apple's on-device model or Bonsai and hear it answer,
/// hands-free (VoiceChatModel, rust/src/voice_chat.rs). Start once, then
/// just talk: a pause ends your turn, you can talk over a reply, it may cut
/// in when you've been going a while, and it speaks up after a quiet spell.
struct VoiceChatView: View {
    @Bindable var model: VoiceChatModel

    private var s: VoiceChatSnapshot { model.snapshot }

    var body: some View {
        List {
            controlSection
            if model.isOn {
                liveSection
            }
            if model.jobPhase != .idle || model.jobPlan != nil {
                jobSection
            }
            if let error = model.error {
                Section {
                    Text(error).forgeForeground(.danger)
                        .accessibilityIdentifier("talk.error")
                }
            }
            conversationSection
        }
        .groupedList()
        .navigationTitle("Talk")
        .inlineNavigationTitle()
        .task {
            // Keep the conversation on screen up to date while off.
            while !Task.isCancelled {
                if !model.isOn { model.refresh() }
                try? await Task.sleep(for: .milliseconds(250))
            }
        }
        .onChange(of: model.isOn) { _, on in
            // Hands-free: the screen stays awake while you talk.
            UIApplication.shared.isIdleTimerDisabled = on
        }
        .onDisappear {
            model.end()
            UIApplication.shared.isIdleTimerDisabled = false
        }
    }

    // MARK: Controls

    @ViewBuilder private var controlSection: some View {
        Section {
            Picker("Model", selection: Binding(get: { model.choiceID }, set: { model.choose($0) })) {
                ForEach(model.choices) { choice in
                    Text(choice.name).tag(choice.id)
                }
            }
            .disabled(model.isOn)
            .accessibilityIdentifier("talk.model")
            if !s.model.available, let reason = s.model.unavailableReason {
                Text(reason).font(.footnote).foregroundStyle(.secondary)
            }
            if !model.recognitionOnDevice {
                // Said before Start: what you say leaves the phone.
                Label(
                    "This iPhone can't recognise speech in your language on its own, so what you say is sent to Apple's servers to be turned into text. The AI still runs on the phone.",
                    systemImage: "icloud"
                )
                .font(.footnote)
                .foregroundStyle(.secondary)
                .accessibilityIdentifier("talk.serverRecognition")
            }
            Toggle("Speak Up on Its Own", isOn: $model.speaksUp)
                .accessibilityIdentifier("talk.speaksUp")
            if model.isOn {
                Button("End Conversation", systemImage: "mic.slash.fill", role: .destructive) {
                    model.end()
                }
                .accessibilityIdentifier("talk.end")
            } else {
                ForgeButton("Start Talking", systemImage: "mic.fill") { await model.start() }
                .accessibilityIdentifier("talk.start")
            }
        } footer: {
            Text("Just talk: a pause ends your turn. Talk over a reply to stop it. After a long stretch it may cut in, and after a quiet spell it speaks up on its own.")
        }
    }

    @ViewBuilder private var liveSection: some View {
        Section {
            HStack(spacing: 12) {
                Image(systemName: phaseSymbol)
                    .font(.title2)
                    .symbolEffect(.pulse, isActive: model.phase != .listening)
                    .frame(width: 32)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    Text(phaseTitle).font(.headline)
                        .accessibilityIdentifier("talk.phase")
                    ProgressView(value: Double(model.level))
                        .accessibilityLabel("Microphone level")
                }
            }
            if !model.hearing.isEmpty {
                Text(model.hearing)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("talk.hearing")
            }
            if model.phase == .speaking || model.phase == .thinking {
                Button("Stop", systemImage: "stop.fill") { model.interrupt() }
                    .accessibilityIdentifier("talk.stop")
            }
            LabeledContent("Voice", value: model.voiceName)
            LabeledContent(
                "Recognition", value: model.recognitionOnDevice ? "On this iPhone" : "Apple's servers")
            LabeledContent(
                "Talked over / cut in / spoke up",
                value: "\(model.bargeIns) / \(model.cutIns) / \(model.speakUps)")
        }
    }

    // MARK: Bonsai's job

    @ViewBuilder private var jobSection: some View {
        Section {
            if let plan = model.jobPlan {
                LabeledContent("Plan", value: planState(plan.status))
                    .accessibilityIdentifier("talk.job.state")
                ForEach(Array(plan.tasks.enumerated()), id: \.element.id) { index, task in
                    Label {
                        Text("\(index + 1). \(task.description)")
                            .font(.callout)
                            .lineLimit(2)
                    } icon: {
                        Image(systemName: taskSymbol(task.status))
                            .accessibilityLabel(taskStateName(task.status))
                    }
                    .accessibilityElement(children: .combine)
                }
                if let question = plan.question, plan.status == .blocked {
                    Text(question).font(.callout.weight(.semibold))
                        .accessibilityIdentifier("talk.job.question")
                }
            } else {
                Text(model.jobPhase == .confirming ? "Waiting for your yes" : "Bonsai is planning")
                    .foregroundStyle(.secondary)
            }
            ForEach(Array(model.jobLines.suffix(3).enumerated()), id: \.offset) { _, line in
                Text(line).font(.footnote).foregroundStyle(.secondary)
            }
        } header: {
            Text("Bonsai")
        } footer: {
            Text("Say \"go ahead\" to start a plan, \"how's it going\" for progress, or \"stop Bonsai\". The finished project is in Python Lab.")
        }
    }

    private func planState(_ state: PlanState) -> String {
        switch state {
        case .planning: "Planning"
        case .awaitingApproval: "Waiting for your go-ahead"
        case .running: "Working"
        case .completed: "Finished"
        case .failed: "Couldn't finish"
        case .stopped: "Stopped"
        case .discarded: "Dropped"
        case .blocked: "Needs your answer"
        }
    }

    private func taskStateName(_ status: TaskStatus) -> String {
        switch status {
        case .ready: "To do"
        case .running: "Running"
        case .verifying: "Checking"
        case .completed: "Passed"
        case .failed: "Failed"
        case .stopped: "Stopped"
        }
    }

    private func taskSymbol(_ status: TaskStatus) -> String {
        switch status {
        case .ready: "circle"
        case .running, .verifying: "circle.dotted"
        case .completed: "checkmark.circle.fill"
        case .failed: "xmark.circle"
        case .stopped: "stop.circle"
        }
    }

    private var phaseTitle: String {
        switch model.phase {
        case .off: "Off"
        case .listening: "Listening"
        case .thinking: "Thinking"
        case .speaking: "Speaking"
        }
    }

    private var phaseSymbol: String {
        switch model.phase {
        case .off: "mic.slash"
        case .listening: "ear"
        case .thinking: "ellipsis.bubble"
        case .speaking: "speaker.wave.2.fill"
        }
    }

    // MARK: Conversation

    @ViewBuilder private var conversationSection: some View {
        Section {
            if s.turns.isEmpty {
                Text("Nothing said yet").foregroundStyle(.secondary)
            }
            // Newest first, so the latest exchange is always in view.
            ForEach(s.turns.reversed(), id: \.id) { turn in
                TurnView(turn: turn)
                    .accessibilityIdentifier("talk.turn")
            }
        } header: {
            Text("Conversation")
        } footer: {
            VStack(alignment: .leading, spacing: 8) {
                if s.forgottenTurns > 0 {
                    Text("The model no longer remembers the first \(s.forgottenTurns) turns: they don't fit its context.")
                }
                if !s.turns.isEmpty {
                    Button("New Conversation", role: .destructive) { model.newConversation() }
                        .accessibilityIdentifier("talk.new")
                }
            }
        }
    }
}

/// One exchange: what you said (or that it spoke up), and its reply.
private struct TurnView: View {
    let turn: VoiceTurn

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if turn.spontaneous {
                Label("Spoke up on its own", systemImage: "sparkles")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            } else {
                Text(turn.heard).font(.callout.weight(.semibold))
            }
            Text(turn.reply.isEmpty ? "…" : turn.reply)
                .font(.callout)
                .textSelection(.enabled)
            Text(detail).font(.footnote.monospacedDigit()).foregroundStyle(.secondary)
            if let error = turn.error {
                Text(error).font(.footnote).forgeForeground(.danger)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var detail: String {
        var parts: [String] = []
        switch turn.state {
        case .answering: parts.append("Answering")
        case .done: parts.append(turn.wrappedUp ? "Wrapped up" : "Done")
        case .stopped: parts.append("Stopped")
        case .refused: parts.append("Declined")
        case .failed: parts.append("Failed")
        }
        if let first = turn.firstTextMs {
            parts.append("first words \(Format.number(Double(first) / 1000, digits: 1)) s")
        }
        return parts.joined(separator: " · ")
    }
}
