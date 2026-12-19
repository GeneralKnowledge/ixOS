@preconcurrency import BBWFFI
import ForgeUI
import SwiftUI

/// Investigate: search stories and claims, and read BBW's investigations.
struct InvestigateView: View {
    @Bindable var model: BBWModel

    var body: some View {
        List {
            if model.searchText.trimmingCharacters(in: .whitespaces).isEmpty {
                Section {
                    ForEach(model.investigations) { inv in
                        NavigationLink(value: Route.investigation(inv.id)) {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(model.categoryName(inv.primaryCategory) ?? "Investigation")
                                    .bbw(BBWType.label).foregroundStyle(.secondary)
                                Text(inv.title).bbw(BBWType.h3)
                                Text(inv.question).bbw(BBWType.small).foregroundStyle(.secondary)
                                if inv.demo { DemoBadge() }
                            }
                            .padding(.vertical, 4)
                        }
                        .accessibilityIdentifier("investigate.item.\(inv.id)")
                    }
                } header: {
                    Text("Investigations").bbw(BBWType.label)
                } footer: {
                    Text("An investigation is a deeper look at one or more stories BBW has analysed.")
                }
            } else {
                let results = model.searchResults
                if results.isEmpty {
                    ForgeStateView.noResults(for: model.searchText)
                } else {
                    ForEach(results) { story in
                        NavigationLink(value: Route.story(story.id)) { StoryRow(story: story, model: model) }
                            .accessibilityIdentifier("investigate.result.\(story.id)")
                    }
                }
            }
        }
        .searchable(text: $model.searchText, prompt: "Stories, claims, places")
        .navigationTitle("Investigate")
    }
}

struct InvestigationView: View {
    let model: BBWModel
    let investigationId: String

    var body: some View {
        if let inv = model.investigation(investigationId) {
            List {
                Section {
                    Text(inv.title).bbw(BBWType.h1)
                    Text(inv.question).bbw(BBWType.lead).foregroundStyle(.secondary)
                    if inv.demo { DemoBadge() }
                    ForgeButton(model.isFollowing(.investigation, inv.id) ? "Following" : "Follow this investigation",
                                systemImage: "bell") {
                        await model.toggleFollow(.investigation, inv.id)
                    }
                    .accessibilityIdentifier("investigation.follow")
                }
                Section {
                    ForEach(inv.stories, id: \.id) { s in
                        NavigationLink(value: Route.story(storyId(for: s.id))) {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(s.bbwHeadline).bbw(BBWType.h3)
                                Text("Original: \(s.originalHeadline)").bbw(BBWType.small).foregroundStyle(.secondary)
                                Text("\(s.problems) problems · \(s.credits) credits").bbw(BBWType.small)
                            }
                        }
                        .accessibilityIdentifier("investigation.story.\(s.id)")
                    }
                } header: {
                    Text("Stories examined").bbw(BBWType.label)
                } footer: {
                    ParodyNotice()
                }
            }
            .inlineNavigationTitle()
        } else {
            ForgeStateView.empty("This investigation isn't available", systemImage: "doc.text.magnifyingglass")
        }
    }

    /// Investigations list analyses by their article id; the feed keys stories by story id.
    private func storyId(for articleId: String) -> String {
        model.core.feed(filter: FeedFilter(category: nil, area: nil, includeQueue: true))
            .first { $0.articleId == articleId }?.id ?? articleId
    }
}
