@preconcurrency import BBWFFI
import ForgeAppKit
import ForgeUI
import SwiftUI

/// A story: BBW's analysis when there is one, otherwise where it stands.
struct StoryDestination: View {
    let model: BBWModel
    let storyId: String

    var body: some View {
        if let story = model.story(storyId) {
            if let articleId = story.articleId {
                ArticleView(model: model, story: story, articleId: articleId)
            } else {
                QueuedStoryView(model: model, story: story)
            }
        } else {
            ForgeStateView.empty("This story is no longer in the feed", systemImage: "newspaper")
        }
    }
}

struct QueuedStoryView: View {
    let model: BBWModel
    let story: StoryCard

    var body: some View {
        List {
            Section {
                Text(story.headline).bbw(BBWType.h2)
                AuditBadge(status: story.auditStatus)
                Text("BBW hasn't published an analysis of this story yet. Follow it to hear when it does.")
                    .bbw(BBWType.body)
                    .foregroundStyle(.secondary)
                ForgeButton(model.isFollowing(.story, story.id) ? "Following" : "Follow this story",
                            systemImage: "bell") {
                    await model.toggleFollow(.story, story.id)
                }
                .accessibilityIdentifier("story.follow")
            }
        }
        .navigationTitle(Labels.audit(story.auditStatus))
        .inlineNavigationTitle()
    }
}

/// The native article reader: the original (headline and link only), BBW's
/// version, the findings with the Skeptic's verdicts, the claims (each can
/// be challenged) and the evidence with its provenance.
struct ArticleView: View {
    let model: BBWModel
    let story: StoryCard
    let articleId: String

    @State private var load: ForgeLoad<Article> = .idle
    @State private var attempt = 0
    @State private var challenging: Claim?

    var body: some View {
        Group {
            switch load {
            case .idle, .loading:
                ForgeStateView.loading("Opening the analysis")
            case .failed(let failure):
                ForgeStateView.failed(
                    failure.title, message: failure.message,
                    retry: ForgeStateAction("Try Again", identifier: "article.retry") { attempt += 1 })
            case .loaded(let article):
                content(article)
            }
        }
        .task(id: attempt) {
            load = .loading
            do {
                load = .loaded(try await model.article(articleId))
            } catch {
                load = .failed(ForgeFailure(error))
            }
        }
        .inlineNavigationTitle()
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                ForgeButton(model.isSaved(story.id) ? "Saved" : "Save",
                            systemImage: model.isSaved(story.id) ? "bookmark.fill" : "bookmark") {
                    await model.toggleSaved(story.id)
                }
                .accessibilityIdentifier("article.save")
            }
        }
        .sheet(item: $challenging) { claim in
            NavigationStack {
                DisputeFormView(model: model,
                                form: DisputeFormModel(core: model.core, storyId: story.id, claim: claim))
            }
        }
    }

    private func content(_ a: Article) -> some View {
        List {
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Text(kicker(a)).bbw(BBWType.label).foregroundStyle(.secondary)
                    Text(a.bbwHeadline).bbw(BBWType.h1).fixedSize(horizontal: false, vertical: true)
                    HStack(spacing: 6) {
                        AuditBadge(status: a.auditStatus)
                        if a.demo { DemoBadge() }
                    }
                    if a.checkworthyClaims > 0 {
                        Text("\(a.claimsWithEvidence) of \(a.checkworthyClaims) checkable claims had evidence to check against.")
                            .bbw(BBWType.small).foregroundStyle(.secondary)
                    }
                }
                VStack(alignment: .leading, spacing: 4) {
                    Text("The original").bbw(BBWType.label).foregroundStyle(.secondary)
                    Text(a.originalHeadline).bbw(BBWType.h3)
                    Text(a.sourceName).bbw(BBWType.small).foregroundStyle(.secondary)
                    if let url = URL(string: a.originalUrl), url.scheme == "https" {
                        Link("Read the original", destination: url)
                            .accessibilityIdentifier("article.original")
                    }
                }
            }

            Section {
                ForEach(Array(a.sentences.enumerated()), id: \.offset) { _, sentence in
                    Text(sentence.text).bbw(BBWType.body)
                }
            } header: {
                Text("BBW's version").bbw(BBWType.label)
            }

            Section {
                ForEach(a.findings) { finding in
                    FindingRow(finding: finding, evidence: a.evidence)
                }
            } header: {
                Text("What BBW found").bbw(BBWType.label)
            } footer: {
                Text("BBW credits the original where it got things right. A separate Skeptic argues against every finding.")
            }

            Section {
                ForEach(a.claims) { claim in
                    VStack(alignment: .leading, spacing: 6) {
                        Text(claim.text).bbw(BBWType.body)
                        HStack {
                            Text(Labels.claimKind(claim.kind) + (claim.attributedTo.map { " to \($0)" } ?? ""))
                                .bbw(BBWType.small).foregroundStyle(.secondary)
                            Spacer()
                            Button("Challenge") { challenging = claim }
                                .buttonStyle(.bordered)
                                .accessibilityIdentifier("article.challenge.\(claim.id)")
                                .accessibilityLabel("Challenge this claim")
                        }
                    }
                    .padding(.vertical, 2)
                }
            } header: {
                Text("Claims in the original").bbw(BBWType.label)
            }

            Section {
                ForEach(a.evidence) { doc in
                    EvidenceRow(doc: doc)
                }
            } header: {
                Text("Evidence").bbw(BBWType.label)
            } footer: {
                Text("Documents BBW fetched itself. Every passage is quoted exactly, with when it was fetched.")
            }

            Section {
                ForEach(a.revisions, id: \.rev) { r in
                    LabeledContent("Revision \(r.rev)", value: r.reason)
                }
            } header: {
                Text("History").bbw(BBWType.label)
            } footer: {
                ParodyNotice()
            }
        }
    }

    private func kicker(_ a: Article) -> String {
        let subject = model.categoryName(a.primaryCategory) ?? "UK"
        let place = a.places.first ?? a.areas.first.map { model.areaName($0) } ?? "UK-wide"
        return "\(subject) · \(place)"
    }
}

struct FindingRow: View {
    let finding: Finding
    let evidence: [EvidenceDoc]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                ForgeBadge(finding.polarity == "credit" ? "Got it right" : Labels.assessment(finding.assessment),
                           systemImage: finding.polarity == "credit" ? "checkmark.seal" : nil,
                           tone: finding.polarity == "credit" ? .success : .neutral)
                if let label = finding.label {
                    ForgeStatus(Labels.verdict(label), tone: BBWStatusTone.verdict[label] ?? .neutral)
                }
            }
            if let excerpt = finding.excerpt {
                Text("“\(excerpt)”").bbw(BBWType.small).italic().foregroundStyle(.secondary)
            }
            Text(finding.finding).bbw(BBWType.body)
            if let suggested = finding.suggested {
                Text("Better: \(suggested)").bbw(BBWType.small)
            }
            if let uncertain = finding.uncertain {
                Text("Uncertain: \(uncertain)").bbw(BBWType.small).foregroundStyle(.secondary)
            }
            if let basis = finding.basis {
                Text(Labels.basis(basis)).bbw(BBWType.small).foregroundStyle(.secondary)
            }
            if let verdict = finding.skepticVerdict {
                VStack(alignment: .leading, spacing: 2) {
                    Text(Labels.skeptic(verdict)).bbw(BBWType.label)
                    if let argument = finding.skepticArgument {
                        Text(argument).bbw(BBWType.small).foregroundStyle(.secondary)
                    }
                }
                .padding(.top, 2)
            }
        }
        .padding(.vertical, 4)
    }
}

struct EvidenceRow: View {
    let doc: EvidenceDoc

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(doc.title).bbw(BBWType.h3)
            Text("\(doc.kind.capitalized) · fetched \(String(doc.fetchedAt.prefix(10)))")
                .bbw(BBWType.small).foregroundStyle(.secondary)
            ForEach(Array(doc.uses.enumerated()), id: \.offset) { _, use in
                VStack(alignment: .leading, spacing: 2) {
                    ForgeStatus(Labels.verdict(use.label == "SUPPORTS" ? "SUPPORTED" : use.label == "REFUTES" ? "REFUTED" : use.label),
                                tone: use.label == "SUPPORTS" ? .success : use.label == "REFUTES" ? .danger : .neutral)
                    Text("“\(use.snippet)”").bbw(BBWType.small)
                }
            }
            if let url = URL(string: doc.url), url.scheme == "https" {
                Link("Open the document", destination: url)
                    .accessibilityIdentifier("article.evidence.\(doc.id)")
            }
        }
        .padding(.vertical, 4)
    }
}
