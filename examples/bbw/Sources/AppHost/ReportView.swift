@preconcurrency import BBWFFI
import ForgeAppKit
import ForgeUI
import SwiftUI

/// Report: challenge a claim with evidence, or propose an investigation.
struct ReportView: View {
    let model: BBWModel
    @State private var editing: DisputeDraft?

    var body: some View {
        List {
            Section {
                Text("Think BBW, or the original story, got something wrong? Challenge a specific claim and show your evidence. Editors review every challenge; nothing you send is published automatically.")
                    .bbw(BBWType.body)
            }

            Section {
                ForEach(model.feed.prefix(10)) { story in
                    NavigationLink(value: Route.story(story.id)) {
                        Text(story.bbwHeadline ?? story.headline).bbw(BBWType.body)
                    }
                    .accessibilityIdentifier("report.pick.\(story.id)")
                }
            } header: {
                Text("Challenge a claim").bbw(BBWType.label)
            } footer: {
                Text("Open an analysis and tap Challenge beside the claim.")
            }

            Section {
                if model.drafts.isEmpty {
                    Text("No drafts").foregroundStyle(.secondary)
                }
                ForEach(model.drafts) { draft in
                    Button {
                        editing = draft
                    } label: {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("“\(draft.claimText)”").bbw(BBWType.body).foregroundStyle(.primary)
                            Text(draft.headline).bbw(BBWType.small).foregroundStyle(.secondary)
                            ForgeStatus("Draft on this phone", tone: BBWStatusTone.dispute["draft"] ?? .neutral)
                        }
                    }
                    .accessibilityIdentifier("report.draft.\(draft.id)")
                    .forgeRowActions {
                        ForgeButton("Delete", systemImage: "trash", role: .destructive) {
                            await model.deleteDraft(draft.id)
                        }
                        .accessibilityIdentifier("report.draft.delete.\(draft.id)")
                    }
                }
            } header: {
                Text("Your challenges").bbw(BBWType.label)
            }

            Section {
                Label("Propose an investigation", systemImage: "doc.badge.plus")
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("report.propose")
            } header: {
                Text("Start an investigation").bbw(BBWType.label)
            } footer: {
                Text("The guided builder (questions, allegations and known facts kept apart, evidence and a timeline) arrives with BBW accounts.")
            }
        }
        .navigationTitle("Report")
        .sheet(item: $editing) { draft in
            if let claim = claim(for: draft) {
                NavigationStack {
                    DisputeFormView(model: model,
                                    form: DisputeFormModel(core: model.core, storyId: draft.storyId,
                                                           claim: claim, draft: draft))
                }
            }
        }
    }

    private func claim(for draft: DisputeDraft) -> Claim? {
        guard let articleId = model.story(draft.storyId)?.articleId,
              let article = model.core.cachedArticle(id: articleId)
        else {
            return Claim(id: draft.claimId, text: draft.claimText, kind: "", attributedTo: nil)
        }
        return article.claims.first { $0.id == draft.claimId }
            ?? Claim(id: draft.claimId, text: draft.claimText, kind: "", attributedTo: nil)
    }
}

/// The claim-level challenge form. Drafts stay on the phone; sending needs a
/// BBW account (the next milestone).
struct DisputeFormView: View {
    let model: BBWModel
    @State var form: DisputeFormModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Form {
            Section {
                Text("“\(form.claim.text)”").bbw(BBWType.body)
            } header: {
                Text("The claim").bbw(BBWType.label)
            }

            Section {
                TextField("Why do you disagree?", text: $form.reason, axis: .vertical)
                    .lineLimit(3...8)
                    .accessibilityIdentifier("dispute.reason")
                error("reason")
                TextField("What is missing or incorrect? (optional)", text: $form.whatIsWrong, axis: .vertical)
                    .lineLimit(2...6)
                    .accessibilityIdentifier("dispute.whatIsWrong")
            } header: {
                Text("Your challenge").bbw(BBWType.label)
            }

            Section {
                TextField("Links, one per line", text: $form.links, axis: .vertical)
                    .lineLimit(2...6)
                    .urlEntry()
                    .accessibilityIdentifier("dispute.links")
                error("urls")
                TextField("Exact quotations, one per line", text: $form.quotations, axis: .vertical)
                    .lineLimit(2...6)
                    .accessibilityIdentifier("dispute.quotations")
                error("quotations")
            } header: {
                Text("Evidence").bbw(BBWType.label)
            } footer: {
                Text("Documents and photos can be attached once you send the challenge.")
            }

            Section {
                Picker("Credit me as", selection: $form.credit) {
                    Text("My name").tag(Credit.named)
                    Text("A pseudonym").tag(Credit.pseudonymous)
                    Text("A confidential source").tag(Credit.confidential)
                }
                .accessibilityIdentifier("dispute.credit")
                if form.credit == .pseudonymous {
                    TextField("Pseudonym", text: $form.pseudonym)
                        .accessibilityIdentifier("dispute.pseudonym")
                    error("pseudonym")
                }
                Picker("Your evidence is", selection: $form.confidentiality) {
                    Text("Public").tag(Confidentiality.public)
                    Text("Confidential").tag(Confidentiality.confidential)
                    Text("Shared with restrictions").tag(Confidentiality.restricted)
                }
                .accessibilityIdentifier("dispute.confidentiality")
            } header: {
                Text("Credit and privacy").bbw(BBWType.label)
            } footer: {
                Text("Confidential sources are known only to BBW's editors.")
            }

            if let message = form.fieldErrors["claim"] ?? form.fieldErrors["form"] {
                ForgeNotice(message, systemImage: "exclamationmark.triangle", tone: .danger)
            }
        }
        .navigationTitle("Challenge this claim")
        .inlineNavigationTitle()
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
                    .accessibilityIdentifier("dispute.cancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                ForgeButton("Save Draft", isWorking: form.isSaving) {
                    Task {
                        if await form.save() {
                            model.reload()
                            dismiss()
                        }
                    }
                }
                .accessibilityIdentifier("dispute.save")
            }
        }
    }

    @ViewBuilder
    private func error(_ field: String) -> some View {
        if let message = form.fieldErrors[field] {
            Text(message).bbw(BBWType.small).forgeForeground(.danger)
                .accessibilityIdentifier("dispute.error.\(field)")
        }
    }
}
