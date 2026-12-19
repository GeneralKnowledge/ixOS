@preconcurrency import BBWFFI
import ForgeAppKit
import ForgeUI
import SwiftUI

/// Discover: the latest UK stories BBW has looked at, by subject and nation.
struct DiscoverView: View {
    @Bindable var model: BBWModel

    var body: some View {
        List {
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    Text("British Broadcasting Watch").bbw(BBWType.label).foregroundStyle(.secondary)
                    Text("Look closer.").bbw(BBWType.display)
                    Text("What UK news stories said, and what the evidence shows.")
                        .bbw(BBWType.lead)
                        .foregroundStyle(.secondary)
                }
                .padding(.vertical, 4)
                if model.info.source == .demo {
                    ForgeNotice(
                        "You're reading fictional demonstration stories. Set a BBW server in Settings for real ones.",
                        systemImage: "theatermasks", tone: .info)
                }
                if let failure = model.refreshFailure {
                    ForgeNotice(failure.message, systemImage: "wifi.exclamationmark", tone: .warning)
                }
            }
            .listRowSeparator(.hidden)

            Section {
                ChipBar(items: model.categories, title: { $0.nav }, selection: $model.category,
                        allTitle: "All subjects", identifier: "discover.subject")
                    .listRowInsets(EdgeInsets())
                ChipBar(items: model.nations, title: { $0.name }, selection: $model.area,
                        allTitle: "Whole UK", identifier: "discover.area")
                    .listRowInsets(EdgeInsets())
                Toggle("Include stories waiting for analysis", isOn: $model.showQueue)
                    .accessibilityIdentifier("discover.queue")
                followButtons
            }

            Section {
                let feed = model.feed
                if feed.isEmpty {
                    ForgeStateView.empty("No stories here yet", systemImage: "newspaper",
                                         description: "Try another subject or nation.")
                } else {
                    ForEach(feed) { story in
                        NavigationLink(value: Route.story(story.id)) {
                            StoryRow(story: story, model: model)
                        }
                        .accessibilityIdentifier("discover.story.\(story.id)")
                    }
                }
            } header: {
                Text("Latest").bbw(BBWType.label)
            } footer: {
                ParodyNotice()
            }
        }
        .listStyle(.plain)
        .navigationTitle("Discover")
        .refreshable { await model.refresh() }
    }

    @ViewBuilder
    private var followButtons: some View {
        if let id = model.category {
            followButton(.category, id, model.categoryName(id) ?? id)
        }
        if let id = model.area {
            followButton(.area, id, model.areaName(id))
        }
    }

    private func followButton(_ kind: FollowKind, _ id: String, _ name: String) -> some View {
        let following = model.isFollowing(kind, id)
        return ForgeButton(LocalizedStringKey(following ? "Following \(name)" : "Follow \(name)"),
                           systemImage: following ? "checkmark.circle.fill" : "plus.circle") {
            await model.toggleFollow(kind, id)
        }
        .accessibilityIdentifier("discover.follow.\(id)")
    }
}

/// A subject's or an area's own feed (from links elsewhere in the app).
struct FeedScreen: View {
    let model: BBWModel
    let title: String
    let category: String?
    let area: String?

    var body: some View {
        let feed = model.core.feed(filter: FeedFilter(category: category, area: area, includeQueue: true))
        List {
            ForEach(feed) { story in
                NavigationLink(value: Route.story(story.id)) { StoryRow(story: story, model: model) }
                    .accessibilityIdentifier("feed.story.\(story.id)")
            }
        }
        .overlay {
            if feed.isEmpty {
                ForgeStateView.empty("No stories here yet", systemImage: "newspaper")
            }
        }
        .navigationTitle(title)
    }
}
