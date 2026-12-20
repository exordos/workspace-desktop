import Foundation
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceMessageActionsTests: XCTestCase {
    private let emoji = WorkspaceMessageReactionEmoji(id: "2764", glyph: "❤️", name: "Heart")

    func testParticipantsRequireCompleteUniqueList() {
        XCTAssertEqual(WorkspaceMessageReaction(emoji: emoji, count: 2, isOwn: false, users: ["a", "b"]).completeUsers, ["a", "b"])
        XCTAssertNil(WorkspaceMessageReaction(emoji: emoji, count: 2, isOwn: false, users: ["a"]).completeUsers)
        XCTAssertNil(WorkspaceMessageReaction(emoji: emoji, count: 2, isOwn: false, users: ["a", "a"]).completeUsers)
        XCTAssertNil(WorkspaceMessageReaction(emoji: emoji, count: 2, isOwn: false).completeUsers)
    }

    func testActionsAndLabelsFollowObservedOwnership() throws {
        let own = message(isOwn: true)
        let other = message(isOwn: false)
        XCTAssertEqual(own.toggle(emoji)?.action, .reaction(emojiID: emoji.id, add: false))
        XCTAssertEqual(other.toggle(emoji)?.action, .reaction(emojiID: emoji.id, add: true))
        XCTAssertNotEqual(
            own.reactions.first?.accessibilityValue,
            other.reactions.first?.accessibilityValue
        )
        XCTAssertEqual(other.reactions.first?.count, 2)
        XCTAssertNil(other.editRequest)
        XCTAssertNil(message(isOwn: false, allowed: false).toggle(emoji))
    }

    func testCatalogChoiceUsesCoreIdentityAndRespectsPermissions() throws {
        let selected = try XCTUnwrap(WorkspaceMessageReactionEmoji.catalog.first { $0.id == "rocket" })
        XCTAssertEqual(selected.glyph, "🚀")
        XCTAssertEqual(message(isOwn: false).toggle(selected)?.action, .reaction(emojiID: "rocket", add: true))
        XCTAssertNil(message(isOwn: false, allowed: false).toggle(selected))
        XCTAssertNil(message(isOwn: false).toggle(.init(id: "not_a_known_reaction", glyph: "?", name: "?")))
        XCTAssertEqual(WorkspaceMessageReactionEmoji(serverID: "rocket").glyph, "🚀")
    }

    func testPendingReactionBelongsOnlyToSameTargetAndEmoji() throws {
        let actions = message(isOwn: true)
        let request = try XCTUnwrap(actions.toggle(emoji))
        let pending: Set<WorkspaceMessageActions.Request> = [request]

        // Даже когда снимок уже поменял направление действия, запрос остаётся занят.
        XCTAssertTrue(message(isOwn: false).isReactionPending(emoji.id, in: pending))
        XCTAssertFalse(actions.isReactionPending("different", in: pending))
        XCTAssertFalse(message(isOwn: true, generation: 2).isReactionPending(emoji.id, in: pending))
    }

    func testEditKeepsSendDraftAndChangesRevision() throws {
        let actions = message(isOwn: true)
        let composer = WorkspaceTextComposerModel(route: actions.target.route)
        composer.edit("Send draft")
        var edit = try XCTUnwrap(WorkspaceMessageEditMode(actions: actions, route: composer.route))
        let revision = edit.revision

        XCTAssertFalse(edit.canSave)
        edit.updateText(" ")
        XCTAssertFalse(edit.canSave)
        edit.updateText("Replacement")
        XCTAssertTrue(edit.canSave)
        XCTAssertNotEqual(edit.revision, revision)
        XCTAssertEqual(edit.originalText, "Original")
        XCTAssertEqual(composer.draft, "Send draft")
        XCTAssertNil(WorkspaceMessageEditMode(actions: message(isOwn: false), route: composer.route))
        XCTAssertNil(WorkspaceMessageEditMode(actions: actions, route: message(isOwn: true, generation: 2).target.route))
    }

    /// Собирает локальный снимок темы для проверки разрешений и границ сессии.
    private func message(isOwn: Bool, allowed: Bool = true, generation: UInt64 = 1) -> WorkspaceMessageActions {
        let route = WorkspaceHistoryRoute(
            scopeID: .init(owner: .init(
                accountID: "account", organizationID: "organization", server: "https://example.test",
                projectID: "project", userID: "user"
            ), generation: generation),
            streamID: UUID(uuid: (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1)),
            topicID: UUID(uuid: (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2))
        )
        return WorkspaceMessageActions(
            target: .init(route: route, messageID: "123"),
            reactions: [.init(emoji: emoji, count: 2, isOwn: isOwn)],
            quickEmoji: [emoji],
            allowsReactions: allowed,
            editableText: isOwn ? "Original" : nil
        )
    }
}
