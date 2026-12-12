import Foundation
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceDirectChatSearchTests: XCTestCase {
    func testSearchTrimsAndMatchesNameAndEmailIgnoringCase() async {
        let model = makeModel(load: { [Self.ada, Self.grace] })
        await model.load(attempt: model.directoryAttempt)

        model.query = "  ADA\n"
        XCTAssertEqual(model.results, [Self.ada])
        model.query = " NAVY.EXAMPLE "
        XCTAssertEqual(model.results, [Self.grace])
        model.query = "unknown"
        XCTAssertTrue(model.results.isEmpty)
        model.query = "   "
        XCTAssertEqual(model.results, [Self.ada, Self.grace])
    }

    func testDirectoryRetryCanResolveToEmpty() async {
        let feed = DirectChatTestFeed()
        let model = makeModel(load: { try await feed.load() })
        let first = model.directoryAttempt
        await model.load(attempt: first)
        XCTAssertEqual(model.directory, .failed)

        model.retryDirectory()
        XCTAssertNotEqual(model.directoryAttempt, first)
        await model.load(attempt: model.directoryAttempt)
        XCTAssertEqual(model.directory, .ready)
        XCTAssertTrue(model.results.isEmpty)
    }

    func testOpenBlocksSecondChoiceAndRetriesTheSamePeer() async throws {
        let feed = DirectChatTestFeed()
        let model = makeModel(open: { try await feed.open($0) })
        await model.load(attempt: model.directoryAttempt)

        model.choose(Self.ada)
        model.startChat()
        let first = try XCTUnwrap(model.selection)
        model.choose(Self.grace)
        model.startChat()
        XCTAssertEqual(model.selection, first)
        let failed = await model.open(first)
        XCTAssertNil(failed)
        XCTAssertEqual(model.openFailure?.error, .Unavailable)

        model.retryOpen()
        let retry = try XCTUnwrap(model.selection)
        XCTAssertNotEqual(retry.id, first.id)
        let destination = await model.open(retry)
        XCTAssertEqual(destination?.route, .init(scopeID: model.scopeID, chatID: .init(rawValue: "chat")))
        let peers = await feed.openedPeers
        XCTAssertEqual(peers, [Self.ada.id, Self.ada.id])
    }

    func testArchivedChatCannotBeRetried() async throws {
        let model = makeModel(open: { _ in throw MobileDirectChatError.Archived })
        await model.load(attempt: model.directoryAttempt)
        model.choose(Self.ada)
        model.startChat()
        let request = try XCTUnwrap(model.selection)
        let destination = await model.open(request)
        XCTAssertNil(destination)
        XCTAssertEqual(model.openFailure?.error, .Archived)
        model.retryOpen()
        XCTAssertNil(model.selection)
    }

    func testDirectoryRejectionDoesNotStartAnotherLoad() async {
        let model = makeModel(load: { throw MobileDirectChatError.Rejected })
        let attempt = model.directoryAttempt
        await model.load(attempt: attempt)
        XCTAssertEqual(model.directory, .rejected)

        model.retryDirectory()
        XCTAssertEqual(model.directoryAttempt, attempt)
        XCTAssertEqual(model.directory, .rejected)
    }

    func testOpenRejectionClearsChoiceAndCannotBeRetried() async throws {
        let model = makeModel(open: { _ in throw MobileDirectChatError.Rejected })
        await model.load(attempt: model.directoryAttempt)
        model.choose(Self.ada)
        model.startChat()
        let request = try XCTUnwrap(model.selection)
        let destination = await model.open(request)
        XCTAssertNil(destination)
        XCTAssertNil(model.chosenPeer)
        XCTAssertEqual(model.openFailure?.error, .Rejected)
        model.retryOpen()
        XCTAssertNil(model.selection)
    }

    func testFilterClearsHiddenChoiceAndPreventsStartingChat() async {
        let model = makeModel()
        await model.load(attempt: model.directoryAttempt)
        model.choose(Self.ada)
        model.query = "ada"
        XCTAssertEqual(model.chosenPeer, Self.ada)

        model.query = "grace"
        XCTAssertNil(model.chosenPeer)
        model.startChat()
        XCTAssertNil(model.selection)

        model.query = ""
        XCTAssertNil(model.chosenPeer)
    }

    func testObsoleteScopeAndLateOpenCannotNavigate() async throws {
        let obsolete = makeModel(sourceGeneration: 1)
        await obsolete.load(attempt: obsolete.directoryAttempt)
        XCTAssertEqual(obsolete.directory, .staleSession)

        let entered = expectation(description: "Open reached the source")
        let feed = DirectChatTestFeed()
        let model = makeModel(open: { _ in await feed.waitForRelease(entered) })
        await model.load(attempt: model.directoryAttempt)
        model.choose(Self.ada)
        model.startChat()
        let request = try XCTUnwrap(model.selection)
        let opening = Task { await model.open(request) }
        await fulfillment(of: [entered], timeout: 1)
        model.cancel()
        await feed.release()
        let destination = await opening.value
        XCTAssertNil(destination)
    }

    nonisolated private static let ada = WorkspaceDirectChatPeer(id: "ada", name: "Ada Lovelace", email: nil)
    nonisolated private static let grace = WorkspaceDirectChatPeer(id: "grace", name: "Grace Hopper", email: "g@navy.example")

    private func makeModel(
        sourceGeneration: UInt64 = 2,
        load: @escaping @Sendable () async throws -> [WorkspaceDirectChatPeer] = {
            [WorkspaceDirectChatSearchTests.ada, WorkspaceDirectChatSearchTests.grace]
        },
        open: @escaping @Sendable (String) async throws -> String = { _ in "chat" }
    ) -> WorkspaceDirectChatSearchModel {
        let owner = OwnerContext(
            accountId: "account", organizationId: "org", server: "https://example.test",
            projectId: "project", userId: "self"
        )
        let scope = WorkspaceSignedInScope(context: owner, generation: 2, projectName: nil).id
        let sourceScope = WorkspaceSignedInScope(context: owner, generation: sourceGeneration, projectName: nil).id
        return WorkspaceDirectChatSearchModel(
            scopeID: scope,
            source: .init(scopeID: sourceScope, load: load, open: open, history: { _ in
                XCTFail("Search does not create history subscriptions")
                return WorkspaceHistorySource { throw CancellationError() }
            })
        )
    }
}

private actor DirectChatTestFeed {
    var openedPeers: [String] = []
    private var loadCount = 0
    private var pendingOpen: CheckedContinuation<String, Never>?

    func load() throws -> [WorkspaceDirectChatPeer] {
        loadCount += 1
        if loadCount == 1 { throw MobileDirectChatError.Unavailable }
        return []
    }

    func open(_ peer: String) throws -> String {
        openedPeers.append(peer)
        if openedPeers.count == 1 { throw MobileDirectChatError.Unavailable }
        return "chat"
    }

    func waitForRelease(_ entered: XCTestExpectation) async -> String {
        await withCheckedContinuation { pending in
            pendingOpen = pending
            entered.fulfill()
        }
    }

    func release() {
        pendingOpen?.resume(returning: "chat")
        pendingOpen = nil
    }
}
