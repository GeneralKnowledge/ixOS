@preconcurrency import BBWFFI
@preconcurrency import ForgeKit
import ForgeAppKit
import Foundation
import Observation

private let log = ForgeLog("BBW")

/// What the screens show and the actions they take. It holds no rules: the
/// feed, filters, saved stories, follows and dispute drafts all come from the
/// Rust core (`rust/src/lib.rs`), and every change goes back to it.
/// ForgeKit's host moves `changes` when Rust commits; the root view then calls
/// `reload()`.
@Observable
@MainActor
public final class BBWModel {
    public let core: AppCore

    public private(set) var categories: [Category] = []
    public private(set) var areas: [Area] = []
    public private(set) var investigations: [Investigation] = []
    public private(set) var saved: [SavedStory] = []
    public private(set) var follows: [Follow] = []
    public private(set) var drafts: [DisputeDraft] = []
    public private(set) var info: ContentInfo

    /// Discover's filters. Nil means every subject or the whole UK.
    public var category: String?
    public var area: String?
    /// Also show stories waiting for or under analysis.
    public var showQueue = false
    /// Investigate's search field.
    public var searchText = ""

    /// A save, follow or delete that failed; the root shows it as an alert.
    public var alert: ForgeAlert<Never>?

    public private(set) var isRefreshing = false
    /// The last refresh's failure, shown above the feed until the next one.
    public private(set) var refreshFailure: ForgeFailure?

    public init(core: AppCore) {
        self.core = core
        info = core.contentInfo()
        reload()
    }

    /// Re-reads what Rust holds. Cheap: no command is waited for.
    public func reload() {
        categories = core.categories()
        areas = core.areas()
        investigations = core.investigations()
        saved = core.saved()
        follows = core.follows()
        drafts = core.drafts()
        info = core.contentInfo()
    }

    // MARK: Reading

    public var feed: [StoryCard] {
        _ = info  // re-read after a reload
        return core.feed(filter: FeedFilter(category: category, area: area, includeQueue: showQueue))
    }

    public var followingFeed: [StoryCard] {
        _ = (info, follows)
        return core.followingFeed()
    }

    public var searchResults: [StoryCard] {
        _ = info
        return core.search(query: searchText)
    }

    public var mainCategories: [Category] { categories.filter(\.mainNav) }
    public var otherCategories: [Category] { categories.filter { !$0.mainNav } }
    /// UK-wide first, then the four nations.
    public var nations: [Area] { areas.filter { $0.kind == .uk || $0.kind == .nation } }

    public func regions(of nation: String) -> [Area] {
        areas.filter { $0.parent == nation && $0.kind == .region }
    }

    public func categoryName(_ id: String?) -> String? {
        guard let id else { return nil }
        return categories.first { $0.id == id }?.name
    }

    public func areaName(_ id: String) -> String {
        areas.first { $0.id == id }?.name ?? id
    }

    public func story(_ id: String) -> StoryCard? { core.story(id: id) }

    public func investigation(_ id: String) -> Investigation? { core.investigation(id: id) }

    /// Opens an analysis (from the server, or the copy kept for offline
    /// reading). Closing the screen cancels the request in Rust.
    public func article(_ id: String) async throws -> Article {
        try await withRustCancellation { try await core.openArticle(id: id, cancellation: $0) }
    }

    public func refresh() async {
        guard !isRefreshing else { return }
        isRefreshing = true
        defer { isRefreshing = false }
        do {
            try await withRustCancellation { try await core.refresh(cancellation: $0) }
            refreshFailure = nil
        } catch AppError.Cancelled, AppError.Interrupted {
            // The person left the screen or the app; nothing to report.
        } catch {
            refreshFailure = ForgeFailure(error)
            log.warn("refresh failed")
        }
        reload()
    }

    // MARK: Saved and following

    public func isSaved(_ storyId: String) -> Bool {
        saved.contains { $0.storyId == storyId }
    }

    public func toggleSaved(_ storyId: String) async {
        do {
            if isSaved(storyId) {
                try await core.unsaveStory(storyId: storyId)
            } else {
                try await core.saveStory(storyId: storyId)
            }
        } catch {
            log.warn("save failed")
            alert = .failure(error)
        }
        reload()
    }

    public func isFollowing(_ kind: FollowKind, _ target: String) -> Bool {
        follows.contains { $0.kind == kind && $0.target == target }
    }

    public func toggleFollow(_ kind: FollowKind, _ target: String) async {
        do {
            if isFollowing(kind, target) {
                try await core.unfollow(kind: kind, target: target)
            } else {
                try await core.follow(kind: kind, target: target)
            }
        } catch {
            log.warn("follow failed")
            alert = .failure(error)
        }
        reload()
    }

    // MARK: Disputes

    public func deleteDraft(_ id: Int64) async {
        do {
            try await core.deleteDraft(id: id)
        } catch {
            alert = .failure(error)
        }
        reload()
    }

    // MARK: Settings

    /// Points the app at a BBW server ("" for the demo) and reads it.
    public func setServer(_ url: String) async throws {
        try await core.setServer(url: url)
        reload()
        await refresh()
    }
}
