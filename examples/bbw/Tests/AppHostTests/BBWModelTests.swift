import BBWApp
@preconcurrency import BBWFFI
import Foundation
import XCTest

/// The screen models against the real Rust core (no mocks), on the bundled
/// fictional demo. Runs with `forge check swift` on Linux and `swift test` on a Mac.
@MainActor
final class BBWModelTests: XCTestCase {
    private func makeCore() throws -> AppCore {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("bbw-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return try AppCore(storageDirectory: dir.path)
    }

    func testDemoFeedFiltersAndSaves() async throws {
        let model = BBWModel(core: try makeCore())
        XCTAssertEqual(model.categories.count, 12)
        XCTAssertFalse(model.feed.isEmpty)
        XCTAssertEqual(model.nations.first?.id, "uk")
        model.area = "scotland"
        XCTAssertTrue(model.feed.allSatisfy { story in story.areas.contains { $0.hasPrefix("scotland") } })
        let story = try XCTUnwrap(model.feed.first)
        await model.toggleSaved(story.id)
        XCTAssertTrue(model.isSaved(story.id))
        await model.toggleFollow(.area, "scotland")
        XCTAssertFalse(model.followingFeed.isEmpty)
        let article = try await model.article(try XCTUnwrap(story.articleId))
        XCTAssertFalse(article.findings.isEmpty)
    }

    func testDisputeFormShowsRustRefusalsByField() async throws {
        let core = try makeCore()
        let model = BBWModel(core: core)
        let story = try XCTUnwrap(model.feed.first)
        let article = try await model.article(try XCTUnwrap(story.articleId))
        let form = DisputeFormModel(core: core, storyId: story.id, claim: article.claims[0])
        let empty = await form.save()
        XCTAssertFalse(empty)
        XCTAssertNotNil(form.fieldErrors["reason"])
        form.reason = "The published figures say otherwise."
        form.links = "https://example.org/a\n\n not a link"
        let badLink = await form.save()
        XCTAssertFalse(badLink)
        XCTAssertNotNil(form.fieldErrors["urls"])
        form.links = "https://example.org/a"
        let saved = await form.save()
        XCTAssertTrue(saved)
        model.reload()
        XCTAssertEqual(model.drafts.first?.claimId, article.claims[0].id)
    }
}
