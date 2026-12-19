@preconcurrency import BBWFFI
import ForgeUI
import SwiftUI

/// Saved: bookmarked stories, what you follow, and new stories in it.
struct SavedView: View {
    let model: BBWModel

    var body: some View {
        List {
            Section {
                if model.saved.isEmpty {
                    Text("Stories you save appear here, and stay readable offline.")
                        .foregroundStyle(.secondary)
                }
                ForEach(model.saved) { item in
                    NavigationLink(value: Route.story(item.storyId)) {
                        Text(item.headline).bbw(BBWType.body)
                    }
                    .accessibilityIdentifier("saved.story.\(item.storyId)")
                    .forgeRowActions {
                        ForgeButton("Remove", systemImage: "bookmark.slash", role: .destructive) {
                            await model.toggleSaved(item.storyId)
                        }
                        .accessibilityIdentifier("saved.remove.\(item.storyId)")
                    }
                }
            } header: {
                Text("Saved stories").bbw(BBWType.label)
            }

            Section {
                if model.follows.isEmpty {
                    Text("Follow a subject, a nation or region, an investigation or a story.")
                        .foregroundStyle(.secondary)
                }
                ForEach(model.follows, id: \.target) { follow in
                    HStack {
                        Text(name(follow)).bbw(BBWType.body)
                        Spacer()
                        ForgeButton("Unfollow") {
                            await model.toggleFollow(follow.kind, follow.target)
                        }
                        .buttonStyle(.borderless)
                        .accessibilityIdentifier("saved.unfollow.\(follow.target)")
                    }
                }
            } header: {
                Text("Following").bbw(BBWType.label)
            }

            let feed = model.followingFeed
            if !feed.isEmpty {
                Section {
                    ForEach(feed) { story in
                        NavigationLink(value: Route.story(story.id)) { StoryRow(story: story, model: model) }
                            .accessibilityIdentifier("saved.following.\(story.id)")
                    }
                } header: {
                    Text("From what you follow").bbw(BBWType.label)
                }
            }
        }
        .navigationTitle("Saved")
    }

    private func name(_ follow: Follow) -> String {
        switch follow.kind {
        case .category: model.categoryName(follow.target) ?? follow.target
        case .area: model.areaName(follow.target)
        case .investigation: model.investigation(follow.target)?.title ?? follow.target
        case .story: model.story(follow.target).map { $0.bbwHeadline ?? $0.headline } ?? follow.target
        }
    }
}
