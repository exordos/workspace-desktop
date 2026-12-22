import Foundation
import SwiftUI
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceFolderChannelTests: XCTestCase {
    func testAssignmentListsOnlyCustomFoldersWithoutThatChat() {
        let scopeID = scope()
        let model = makeModel(scopeID: scopeID)
        let row = WorkspaceFolderChannelRow.channel(channel())
        let custom = WorkspaceFolderChannelFolder(id: activeFolder, title: "Work", unreadCount: nil, rows: [], isCustom: true)
        let occupied = WorkspaceFolderChannelFolder(
            id: .folder(UUID()), title: "Projects", unreadCount: nil, rows: [row], isCustom: true
        )
        let system = WorkspaceFolderChannelFolder(id: .allChats, title: "All chats", unreadCount: nil, rows: [])
        model.apply(.init(scopeID: scopeID, status: .ready, folders: [system, occupied, custom]))
        XCTAssertEqual(model.availableFolders(for: row.id), [custom])
    }

    func testFolderCommandOnlyReachesSourceForMatchingGeneration() async {
        let scopeID = scope()
        let model = WorkspaceFolderChannelModel(scopeID: scopeID, source: .init(
            subscribe: { throw CancellationError() },
            retry: {},
            execute: { _ in throw MobileFolderCommandError.InvalidTitle }
        ))
        let command = MobileFolderCommand.create(id: UUID().uuidString, title: "")
        model.apply(.init(scopeID: scopeID, status: .ready, folders: []))
        XCTAssertTrue(model.canManageFolders)

        do {
            try await model.execute(command, scopeID: scope(generation: 2))
            XCTFail("The stale generation must be rejected")
        } catch {
            XCTAssertEqual(error as? MobileFolderCommandError, .StaleSession)
        }

        do {
            try await model.execute(command, scopeID: scopeID)
            XCTFail("The source result must reach the current caller")
        } catch {
            XCTAssertEqual(error as? MobileFolderCommandError, .InvalidTitle)
        }
    }

    func testOpeningChannelAndSpecificTopicKeepsFolderAndOrder() throws {
        let scopeID = scope()
        let model = makeModel(scopeID: scopeID)
        let stream = channel()
        let chat = WorkspaceChatListRow(id: "chat", title: "Direct", preview: nil, lastMessageAt: nil)
        let folders: [WorkspaceFolderChannelFolder] = [
            .init(id: activeFolder, title: "Work", unreadCount: nil, rows: [
                .channel(stream),
                .chat(chat, unreadCount: 0),
            ]),
            .init(id: .allChats, title: "All chats", unreadCount: 4, rows: [.channel(stream)]),
        ]
        model.apply(.init(scopeID: scopeID, status: .ready, folders: folders))
        XCTAssertEqual(model.folders, folders)
        XCTAssertEqual(model.activeFolderID, .allChats)

        model.selectFolder(activeFolder)
        XCTAssertEqual(model.activeFolder?.rows, folders.first?.rows)

        let authorized = try XCTUnwrap(stream.topics.last)
        XCTAssertEqual(model.channel(id: stream.id)?.topics, stream.topics)
        XCTAssertEqual(model.topicSelection(streamID: stream.id, topicID: authorized.id), .init(
            scopeID: scopeID,
            streamID: stream.id,
            topicID: authorized.id,
            channelTitle: stream.title,
            topicTitle: authorized.title
        ))
        XCTAssertEqual(model.activeFolderID, activeFolder)
        XCTAssertNil(model.topicSelection(streamID: UUID(), topicID: authorized.id))
        XCTAssertNil(model.topicSelection(streamID: stream.id, topicID: UUID()))
    }

    func testRemovedFolderAndRevokedTopicsStopResolving() throws {
        let scopeID = scope()
        let model = makeModel(scopeID: scopeID)
        let stream = channel()
        let topic = try XCTUnwrap(stream.topics.first)
        model.apply(.init(scopeID: scopeID, status: .ready, folders: [
            .init(id: .allChats, title: "All chats", unreadCount: 0, rows: [.channel(stream)]),
            .init(id: activeFolder, title: "Work", unreadCount: 0, rows: [.channel(stream)]),
        ]))
        model.selectFolder(activeFolder)

        let updatedStream = WorkspaceFolderChannelChannel(
            id: stream.id,
            title: stream.title,
            preview: nil,
            lastMessageAt: nil,
            unreadCount: nil,
            topics: []
        )
        model.apply(.init(scopeID: scopeID, status: .loading, folders: [
            .init(id: .allChats, title: "All chats", unreadCount: nil, rows: [.channel(updatedStream)]),
        ]))
        XCTAssertEqual(model.activeFolderID, .allChats)
        XCTAssertNil(model.topicSelection(streamID: stream.id, topicID: topic.id))

        model.apply(.init(scopeID: scopeID, status: .failed, folders: []))
        XCTAssertNil(model.channel(id: stream.id))
    }

    func testOtherOwnerAndGenerationCannotReplaceSnapshot() {
        let scopeID = scope()
        let model = makeModel(scopeID: scopeID)
        let ownFolder = WorkspaceFolderChannelFolder(id: .allChats, title: "Mine", unreadCount: nil, rows: [])
        model.apply(.init(scopeID: scopeID, status: .ready, folders: [ownFolder]))
        model.apply(.init(scopeID: scope(accountID: "foreign"), status: .loading, folders: []))
        model.apply(.init(scopeID: scope(generation: 2), status: .failed, folders: []))
        XCTAssertEqual(model.folders, [ownFolder])
        XCTAssertEqual(model.status, .ready)
    }

    func testPendingSnapshotDropsPreviouslyAvailableFolderAndTopic() throws {
        let scopeID = scope()
        let model = makeModel(scopeID: scopeID)
        let stream = channel()
        let topic = try XCTUnwrap(stream.topics.first)
        let oldFolder = WorkspaceFolderChannelFolder(id: activeFolder, title: "Mine", unreadCount: 0, rows: [.channel(stream)])
        let freshAll = WorkspaceFolderChannelFolder(id: .allChats, title: "All chats", unreadCount: 0, rows: [])

        model.apply(.init(scopeID: scopeID, status: .loading, folders: [oldFolder]))
        XCTAssertEqual(model.activeFolder, oldFolder)
        XCTAssertNotNil(model.topicSelection(streamID: stream.id, topicID: topic.id))

        model.apply(.init(scopeID: scopeID, status: .loading, folders: nil, allChats: freshAll))
        XCTAssertEqual(model.status, .loading)
        XCTAssertFalse(model.hasFolderList)
        XCTAssertTrue(model.folders.isEmpty)
        XCTAssertEqual(model.activeFolderID, .allChats)
        XCTAssertNil(model.topicSelection(streamID: stream.id, topicID: topic.id))

        model.apply(.init(scopeID: scopeID, status: .ready, folders: [], allChats: freshAll))
        XCTAssertEqual(model.folders, [freshAll])
        XCTAssertEqual(model.status, .ready)
    }

    func testUnexpectedEndDropsPreviouslyAvailableTopic() async throws {
        let scopeID = scope()
        let stream = channel()
        let topic = try XCTUnwrap(stream.topics.first)
        let feed = AsyncStream<WorkspaceFolderChannelSnapshot>.makeStream()
        let liveFolder = WorkspaceFolderChannelFolder(id: .allChats, title: "All chats", unreadCount: 0, rows: [.channel(stream)])
        let model = WorkspaceFolderChannelModel(scopeID: scopeID, source: .init(
            subscribe: {
                return .init(
                    next: {
                        var iterator = feed.stream.makeAsyncIterator()
                        return await iterator.next()
                    },
                    close: { feed.continuation.finish() }
                )
            },
            retry: {}
        ))
        let previouslyConfirmed = WorkspaceFolderChannelSnapshot(scopeID: scopeID, status: .ready, folders: [liveFolder])
        model.apply(previouslyConfirmed)
        XCTAssertNotNil(model.topicSelection(streamID: stream.id, topicID: topic.id))

        feed.continuation.yield(previouslyConfirmed)
        feed.continuation.finish()
        await model.observe(attempt: model.attempt)
        XCTAssertEqual(model.status, .failed)
        XCTAssertFalse(model.hasFolderList)
        XCTAssertNil(model.topicSelection(streamID: stream.id, topicID: topic.id))
    }

    func testConfirmedEmptyFoldersExposeCurrentAllChats() {
        let scopeID = scope()
        let model = makeModel(scopeID: scopeID)
        let stream = channel()
        let allChats = WorkspaceFolderChannelFolder(id: .allChats, title: "All chats", unreadCount: 4, rows: [.channel(stream)])

        model.apply(.init(scopeID: scopeID, status: .loading, folders: nil, allChats: allChats))
        XCTAssertFalse(model.hasFolderList)
        XCTAssertTrue(model.folders.isEmpty)

        model.apply(.init(scopeID: scopeID, status: .ready, folders: [], allChats: allChats))
        XCTAssertTrue(model.hasFolderList)
        XCTAssertEqual(model.folders, [allChats])
        XCTAssertEqual(model.channel(id: stream.id), stream)
    }

    func testCatalogSearchMatchesTopicsAndDirectPeer() {
        let topic = WorkspaceFolderChannelTopic(id: UUID(), title: "Release Notes", preview: nil, lastMessageAt: nil, unreadCount: nil)
        let channel = WorkspaceFolderChannelChannel(id: UUID(), title: "Engineering", preview: nil, lastMessageAt: nil, unreadCount: nil, topics: [topic])
        var chat = WorkspaceChatListRow(id: UUID().uuidString, title: "Ada", preview: nil, lastMessageAt: nil)
        chat.peerEmail = "ada@example.org"
        XCTAssertTrue(workspaceCatalogSearchMatches(.channel(channel), query: "  NOTES "))
        XCTAssertTrue(workspaceCatalogSearchMatches(.chat(chat, unreadCount: nil), query: "EXAMPLE.ORG"))
        XCTAssertFalse(workspaceCatalogSearchMatches(.channel(channel), query: "missing"))
        XCTAssertFalse(workspaceCatalogSearchMatches(.chat(chat, unreadCount: nil), query: "  "))
    }

    func testCatalogSearchSeparatesCurrentFolderWithoutDuplicates() {
        let first = WorkspaceFolderChannelRow.chat(
            WorkspaceChatListRow(id: UUID().uuidString, title: "Alpha", preview: nil, lastMessageAt: nil), unreadCount: nil
        )
        let second = WorkspaceFolderChannelRow.chat(
            WorkspaceChatListRow(id: UUID().uuidString, title: "Alpine", preview: nil, lastMessageAt: nil), unreadCount: nil
        )
        let folder = WorkspaceFolderChannelFolder(id: .folder(UUID()), title: "Work", unreadCount: nil, rows: [first])
        let all = WorkspaceFolderChannelFolder(id: .allChats, title: "All", unreadCount: nil, rows: [first, second])
        let results = workspaceCatalogSearchSections(current: folder, all: all, query: "al")
        XCTAssertEqual(results.inside, [first])
        XCTAssertEqual(results.outside, [second])
        let allResults = workspaceCatalogSearchSections(current: all, all: all, query: "al")
        XCTAssertEqual(allResults.inside, [first, second])
        XCTAssertTrue(allResults.outside.isEmpty)
    }

    func testHistoryRouteSeparatesTopicsAndDirectChat() {
        let scopeID = scope()
        let stream = channel()
        let first = WorkspaceHistoryRoute(scopeID: scopeID, streamID: stream.id, topicID: stream.topics[0].id)
        let second = WorkspaceHistoryRoute(scopeID: scopeID, streamID: stream.id, topicID: stream.topics[1].id)
        let direct = WorkspaceHistoryRoute(scopeID: scopeID, chatID: .init(rawValue: stream.id.uuidString))
        XCTAssertEqual(Set([first, second, direct]).count, 3)
    }

    func testRetryPublishesNewAttemptAndResubscribes() async {
        let scopeID = scope()
        let retry = XCTestExpectation(description: "Повтор запрашивает обновление каталога")
        let feed = AsyncStream<WorkspaceFolderChannelSnapshot>.makeStream()
        let connected = XCTestExpectation(description: "После повтора экран слушает новую подписку")
        let model = WorkspaceFolderChannelModel(scopeID: scopeID, source: .init(
            subscribe: {
                connected.fulfill()
                return .init(
                    next: {
                        var iterator = feed.stream.makeAsyncIterator()
                        return await iterator.next()
                    },
                    close: { feed.continuation.finish() }
                )
            },
            retry: { retry.fulfill() }
        ))
        model.apply(.init(scopeID: scopeID, status: .failed, folders: nil))
        let failedAttempt = model.attempt

        model.retry()
        XCTAssertEqual(model.status, .loading)
        XCTAssertNotEqual(model.attempt, failedAttempt)
        await model.observe(attempt: failedAttempt)
        let observing = Task { await model.observe(attempt: model.attempt) }
        defer { observing.cancel() }
        await fulfillment(of: [retry, connected], timeout: 2)
    }

    func testLatestColdLinkWaitsForCatalogThenOpensExactTopicOnce() throws {
        let scopeID = scope()
        let model = makeModel(scopeID: scopeID)
        let stream = channel()
        let requested = stream.topics[1]
        let earlier = URL(string: "ew://open/earlier")!
        let latest = URL(string: "ew://open/latest")!
        var inbox = WorkspaceTopicLinkInbox()
        inbox.receive(earlier, in: .restoring)
        inbox.receive(latest, in: .restoring)
        XCTAssertNil(inbox.requestID(for: scopeID))
        inbox.update(.scoped(scopeID))
        let id = try XCTUnwrap(inbox.requestID(for: scopeID))

        let resolve: (URL) -> MobileWorkspaceTopicLink? = { url in
            XCTAssertEqual(url, latest)
            return .init(streamId: stream.id.uuidString, topicId: requested.id.uuidString)
        }
        XCTAssertNil(inbox.take(id, scopeID: scopeID, folders: model) { _ in
            XCTFail("Каталог ещё загружается")
            return nil
        })
        model.apply(.init(scopeID: scopeID, status: .ready, folders: [
            .init(id: .allChats, title: "All chats", unreadCount: nil, rows: [.channel(stream)]),
        ]))
        let destination = try XCTUnwrap(inbox.take(id, scopeID: scopeID, folders: model, resolve: resolve))
        XCTAssertEqual(destination.topicID, requested.id)
        XCTAssertEqual(destination.streamID, stream.id)
        XCTAssertNil(inbox.take(id, scopeID: scopeID, folders: model, resolve: resolve))

        var navigation = WorkspaceSignedInNavigation(scopeID: scopeID, sections: [.messenger, .profile])
        var profilePath = NavigationPath()
        profilePath.append("Current project")
        navigation.setPath(profilePath, for: .profile)
        navigation.openTopic(destination)
        XCTAssertEqual(navigation.selection, .messenger)
        XCTAssertEqual(navigation.path(for: .messenger).count, 2)
        XCTAssertEqual(navigation.path(for: .profile).count, 1)
    }

    func testLinkIsDiscardedOnScopeLossAndAReplacedIDCannotConsumeLatest() throws {
        let scopeID = scope()
        let url = URL(string: "ew://open/test")!
        let model = makeModel(scopeID: scopeID)
        var inbox = WorkspaceTopicLinkInbox()
        inbox.receive(url, in: .scoped(scopeID))
        let earlier = try XCTUnwrap(inbox.requestID(for: scopeID))
        inbox.receive(url, in: .scoped(scopeID))
        let latest = try XCTUnwrap(inbox.requestID(for: scopeID))
        XCTAssertNotEqual(earlier, latest)
        model.apply(.init(scopeID: scopeID, status: .ready, folders: []))
        XCTAssertNil(inbox.take(earlier, scopeID: scopeID, folders: model) { _ in
            XCTFail("Устаревший запрос не должен разбираться")
            return nil
        })
        XCTAssertEqual(inbox.requestID(for: scopeID), latest)

        for session in [WorkspaceTopicLinkInbox.Session.scoped(scope(accountID: "different")),
                        .scoped(scope(generation: 2)), .unavailable] {
            inbox.receive(url, in: .scoped(scopeID))
            inbox.update(session)
            inbox.update(.scoped(scopeID))
            XCTAssertNil(inbox.requestID(for: scopeID))
        }

        inbox.receive(url, in: .restoring)
        inbox.update(.unavailable)
        inbox.update(.scoped(scopeID))
        XCTAssertNil(inbox.requestID(for: scopeID))
    }

    func testDeniedLinkIsConsumedWithoutADestination() throws {
        let scopeID = scope()
        let model = makeModel(scopeID: scopeID)
        let stream = channel()
        let topic = stream.topics[0]
        let url = URL(string: "ew://open/test")!
        model.apply(.init(scopeID: scopeID, status: .ready, folders: []))
        var inbox = WorkspaceTopicLinkInbox()
        inbox.receive(url, in: .scoped(scopeID))
        let removed = try XCTUnwrap(inbox.requestID(for: scopeID))
        XCTAssertNil(inbox.take(removed, scopeID: scopeID, folders: model) { _ in
            .init(streamId: stream.id.uuidString, topicId: topic.id.uuidString)
        })
        XCTAssertNil(inbox.requestID(for: scopeID))

        inbox.receive(url, in: .scoped(scopeID))
        let invalid = try XCTUnwrap(inbox.requestID(for: scopeID))
        XCTAssertNil(inbox.take(invalid, scopeID: scopeID, folders: model) { _ in nil })
        XCTAssertNil(inbox.requestID(for: scopeID))
    }

    func testTopicRetryKeepsIdentityForAmbiguousFailureAndSeparatesRoutes() async throws {
        let scopeID = scope()
        let first = channel()
        let second = channel()
        let recorder = TopicAttemptRecorder(errors: [.Unavailable, .Unavailable, .Rejected, .Unavailable])
        let model = WorkspaceFolderChannelModel(scopeID: scopeID, source: .init(
            subscribe: { throw CancellationError() }, retry: {},
            createTopic: { stream, id, name in try await recorder.create(stream, id, name) }
        ))
        model.apply(.init(scopeID: scopeID, status: .ready, folders: [
            .init(id: .allChats, title: "All", unreadCount: nil, rows: [.channel(first), .channel(second)])
        ]))
        for (stream, name) in [(first.id, "  Plan  "), (second.id, "Plan"), (first.id, "Plan"), (first.id, "Plan")] {
            do { try await model.createTopic(streamID: stream, name: name) } catch { }
        }
        let calls = await recorder.calls
        XCTAssertEqual(calls.count, 4)
        XCTAssertEqual(calls[0].name, "Plan")
        XCTAssertNotEqual(calls[0].id, calls[1].id)
        XCTAssertEqual(calls[0].id, calls[2].id)
        XCTAssertNotEqual(calls[2].id, calls[3].id)
        do {
            try await model.createTopic(streamID: UUID(), name: "Plan")
            XCTFail("Unknown channel must be rejected")
        } catch { XCTAssertEqual(error as? MobileDirectChatError, .StaleSession) }
    }

    func testCancelledCallerKeepsPendingTopicAttemptForReopenedForm() async throws {
        let scopeID = scope()
        let stream = channel()
        let gate = PendingTopicAttempt()
        let model = WorkspaceFolderChannelModel(scopeID: scopeID, source: .init(
            subscribe: { throw CancellationError() }, retry: {},
            createTopic: { _, id, _ in try await gate.create(id) }
        ))
        model.apply(.init(scopeID: scopeID, status: .ready, folders: [
            .init(id: .allChats, title: "All", unreadCount: nil, rows: [.channel(stream)])
        ]))
        let dismissed = Task { try await model.createTopic(streamID: stream.id, name: "Plan") }
        await gate.waitUntilStarted()
        dismissed.cancel()
        await gate.fail()
        _ = try? await dismissed.value
        do { try await model.createTopic(streamID: stream.id, name: " Plan ") } catch { }
        let ids = await gate.ids
        XCTAssertEqual(ids.count, 2)
        XCTAssertEqual(ids[0], ids[1])
    }

    func testCancelledSuccessfulTopicAttemptIsReusedUntilSnapshotContainsIt() async throws {
        let scopeID = scope()
        let stream = channel()
        let gate = PendingTopicAttempt()
        let model = WorkspaceFolderChannelModel(scopeID: scopeID, source: .init(
            subscribe: { throw CancellationError() }, retry: {},
            createTopic: { _, id, _ in try await gate.create(id) }
        ))
        model.apply(.init(scopeID: scopeID, status: .ready, folders: [
            .init(id: .allChats, title: "All", unreadCount: nil, rows: [.channel(stream)])
        ]))
        let dismissed = Task { try await model.createTopic(streamID: stream.id, name: "Plan") }
        await gate.waitUntilStarted()
        dismissed.cancel()
        await gate.succeed()
        try await dismissed.value
        try await model.createTopic(streamID: stream.id, name: " Plan ")
        let ids = await gate.ids
        XCTAssertEqual(ids.count, 1)
        let reflected = WorkspaceFolderChannelChannel(id: stream.id, title: stream.title, preview: nil,
            lastMessageAt: nil, unreadCount: nil, topics: stream.topics + [
                .init(id: ids[0], title: "Plan", preview: nil, lastMessageAt: nil, unreadCount: nil)
            ])
        model.apply(.init(scopeID: scopeID, status: .ready, folders: [
            .init(id: .allChats, title: "All", unreadCount: nil, rows: [.channel(reflected)])
        ]))
        XCTAssertEqual(model.channel(id: stream.id)?.topics.last?.id, ids[0])
    }

    private let activeFolder: WorkspaceFolderChannelFolder.ID = .folder(UUID())

    private func channel() -> WorkspaceFolderChannelChannel {
        .init(id: UUID(), title: "Announcements", preview: nil, lastMessageAt: nil, unreadCount: 4, topics: [
            .init(id: UUID(), title: "Launch", preview: nil, lastMessageAt: nil, unreadCount: 0),
            .init(id: UUID(), title: "Design", preview: nil, lastMessageAt: nil, unreadCount: 4),
        ])
    }

    private func makeModel(scopeID: WorkspaceSignedInScope.ID) -> WorkspaceFolderChannelModel {
        .init(scopeID: scopeID, source: .init(subscribe: { throw CancellationError() }, retry: {}))
    }

    private func scope(accountID: String = "test", generation: UInt64 = 1) -> WorkspaceSignedInScope.ID {
        .init(owner: .init(
            accountID: accountID,
            organizationID: "org",
            server: "https://test.example",
            projectID: "project",
            userID: "user"
        ), generation: generation)
    }
}

private actor TopicAttemptRecorder {
    struct Call { let stream: UUID; let id: UUID; let name: String }
    private var errors: [MobileDirectChatError]
    private(set) var calls: [Call] = []
    init(errors: [MobileDirectChatError]) { self.errors = errors }
    func create(_ stream: UUID, _ id: UUID, _ name: String) throws {
        calls.append(.init(stream: stream, id: id, name: name))
        if !errors.isEmpty { throw errors.removeFirst() }
    }
}

private actor PendingTopicAttempt {
    private(set) var ids: [UUID] = []
    private var started: CheckedContinuation<Void, Never>?
    private var pending: CheckedContinuation<Void, any Error>?
    func waitUntilStarted() async {
        if !ids.isEmpty { return }
        await withCheckedContinuation { started = $0 }
    }
    func create(_ id: UUID) async throws {
        ids.append(id)
        started?.resume()
        started = nil
        if ids.count == 1 {
            try await withCheckedThrowingContinuation { pending = $0 }
        } else { throw MobileDirectChatError.Unavailable }
    }
    func succeed() {
        pending?.resume()
        pending = nil
    }
    func fail() {
        pending?.resume(throwing: MobileDirectChatError.Unavailable)
        pending = nil
    }
}
