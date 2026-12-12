import Foundation
import UIKit
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceChatListTests: XCTestCase {
    func testMessengerListFontsAreRegistered() throws {
        for name in ["Inter-Regular", "Inter-Medium"] {
            let font = try XCTUnwrap(UIFont(name: name, size: 14), "Шрифт списка должен быть доступен приложению")
            XCTAssertEqual(font.fontName, name)
        }
    }

    func testOnlyReadySnapshotConfirmsEmptyList() async throws {
        let feed = TestChatListFeed()
        let scopeID = scope()
        let model = WorkspaceChatListModel(scopeID: scopeID, source: feed.source)
        let task = observe(model)
        defer { task.cancel() }

        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.status, .loading)
        feed.send(.init(scopeID: scopeID, status: .loading, rows: []))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.status, .loading)
        feed.send(.init(scopeID: scopeID, status: .ready, rows: nil))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.status, .loading)
        feed.send(.init(scopeID: scopeID, status: .ready, rows: []))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.status, .ready)
        XCTAssertEqual(model.rows, [])
    }

    func testCachedRowsSurviveFailureAndRetryUntilNewReadySnapshot() async throws {
        let original = TestChatListFeed()
        let retried = TestChatListFeed()
        let scopeID = scope()
        let cached = row()
        let retry = DelayedChatRetry()
        let connector = FeedConnector([original, retried])
        let model = WorkspaceChatListModel(
            scopeID: scopeID,
            source: .init(
                subscribe: { try await connector.connect() },
                retry: { await retry.waitForPublication() }
            )
        )
        let firstTask = observe(model)
        defer { firstTask.cancel() }

        try await original.waitUntilWaiting()
        original.send(.init(scopeID: scopeID, status: .failed, rows: [cached]))
        try await original.waitUntilWaiting()
        XCTAssertEqual(model.status, .failed)
        XCTAssertEqual(model.rows, [cached])

        model.retry()
        XCTAssertEqual(model.status, .loading)
        XCTAssertEqual(model.rows, [cached])
        firstTask.cancel()

        let retryTask = observe(model)
        defer { retryTask.cancel() }
        await fulfillment(of: [retry.requested], timeout: 2)

        // Повтор уже принят в очередь, а watch всё ещё может хранить старую ошибку.
        retryTask.cancel()
        let reopenedTask = observe(model)
        defer { reopenedTask.cancel() }
        await Task.yield()
        let remainingFeeds = await connector.remainingFeeds
        XCTAssertEqual(remainingFeeds, 1)
        XCTAssertEqual(model.status, .loading)
        XCTAssertEqual(model.rows, [cached])

        await retry.publish()
        try await retried.waitUntilWaiting()
        // Быстрый сбой уже новой попытки можно показать, даже если Loading пропущен.
        retried.send(.init(scopeID: scopeID, status: .failed, rows: nil))
        try await retried.waitUntilWaiting()
        XCTAssertEqual(model.status, .failed)
        XCTAssertEqual(model.rows, [cached])

        retried.send(.init(scopeID: scopeID, status: .ready, rows: []))
        try await retried.waitUntilWaiting()
        XCTAssertEqual(model.status, .ready)
        XCTAssertTrue(model.rows.isEmpty)
    }

    func testRejectsSnapshotsFromOtherOwnerAndGeneration() async throws {
        let feed = TestChatListFeed()
        let scopeID = scope()
        let model = WorkspaceChatListModel(scopeID: scopeID, source: feed.source)
        let task = observe(model)
        defer { task.cancel() }

        try await feed.waitUntilWaiting()
        feed.send(.init(scopeID: scope(accountID: "other"), status: .ready, rows: [row()]))
        try await feed.waitUntilWaiting()
        feed.send(.init(scopeID: scope(generation: 2), status: .failed, rows: [row()]))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.status, .loading)
        XCTAssertTrue(model.rows.isEmpty)

        feed.send(.init(scopeID: scopeID, status: .ready, rows: [row()]))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.rows, [row()])
    }

    func testCancellationClosesSubscriptionBeforeNextReturnsAndDropsLateSnapshot() async {
        let scopeID = scope()
        let late = DelayedChatSnapshot()
        let closed = XCTestExpectation(description: "Отмена закрыла ожидающую подписку")
        closed.assertForOverFulfill = false
        let model = WorkspaceChatListModel(
            scopeID: scopeID,
            source: .init(
                subscribe: { .init(next: { await late.next() }, close: { closed.fulfill() }) },
                retry: {}
            )
        )
        let task = observe(model)
        await fulfillment(of: [late.waiting], timeout: 2)
        task.cancel()
        await fulfillment(of: [closed], timeout: 2)

        await late.finish(.init(scopeID: scopeID, status: .ready, rows: [row()]))
        await task.value
        XCTAssertEqual(model.status, .loading)
        XCTAssertTrue(model.rows.isEmpty)
    }

    /// Привязывает задачу к номеру попытки до её запуска.
    private func observe(_ model: WorkspaceChatListModel) -> Task<Void, Never> {
        let attempt = model.attempt
        return Task { await model.observe(attempt: attempt) }
    }

    private func scope(accountID: String = "current", generation: UInt64 = 1)
        -> WorkspaceSignedInScope.ID
    {
        .init(
            owner: .init(
                accountID: accountID,
                organizationID: "org",
                server: "https://example.test",
                projectID: "project",
                userID: "owner"
            ),
            generation: generation
        )
    }

    private func row() -> WorkspaceChatListRow {
        .init(id: "cached", title: "Cached chat", preview: "Hello", lastMessageAt: nil)
    }
}

/// Поток сообщит о каждом next после применения предыдущего снимка.
private struct TestChatListFeed: Sendable {
    private let events = AsyncStream<WorkspaceChatListSnapshot>.makeStream()
    private let requests = AsyncStream<Void>.makeStream()

    var source: WorkspaceChatListSource {
        .init(
            subscribe: {
                .init(
                    next: {
                        requests.continuation.yield()
                        var iterator = events.stream.makeAsyncIterator()
                        return await iterator.next()
                    },
                    close: {
                        events.continuation.finish()
                        requests.continuation.finish()
                    }
                )
            },
            retry: {}
        )
    }

    func send(_ snapshot: WorkspaceChatListSnapshot) {
        events.continuation.yield(snapshot)
    }

    /// Ждёт следующего запроса модели с ограничением времени для зависшего теста.
    func waitUntilWaiting() async throws {
        try await withThrowingTaskGroup(of: Void.self) { group in
            group.addTask {
                var iterator = requests.stream.makeAsyncIterator()
                guard await iterator.next() != nil else { throw FeedError.closed }
            }
            group.addTask {
                try await Task.sleep(for: .seconds(2))
                throw FeedError.timedOut
            }
            defer { group.cancelAll() }
            _ = try await group.next()
        }
    }
}

private enum FeedError: Error {
    case closed
    case timedOut
}

/// Даёт повторному подключению отдельный поток, как это делает ядро.
private actor FeedConnector {
    private var feeds: [TestChatListFeed]

    init(_ feeds: [TestChatListFeed]) {
        self.feeds = feeds
    }

    var remainingFeeds: Int { feeds.count }

    func connect() async throws -> WorkspaceChatListSubscription {
        guard !feeds.isEmpty else { throw FeedError.closed }
        return try await feeds.removeFirst().source.subscribe()
    }
}

/// Тест сам выпускает уже ожидающий ответ, даже когда его подписка закрыта.
private actor DelayedChatSnapshot {
    let waiting = XCTestExpectation(description: "Подписка ждёт ответ")
    private var pending: CheckedContinuation<WorkspaceChatListSnapshot?, Never>?
    private var snapshot: WorkspaceChatListSnapshot?

    func next() async -> WorkspaceChatListSnapshot? {
        await withCheckedContinuation { continuation in
            pending = continuation
            waiting.fulfill()
            if let snapshot { finish(snapshot) }
        }
    }

    func finish(_ snapshot: WorkspaceChatListSnapshot) {
        self.snapshot = snapshot
        pending?.resume(returning: snapshot)
        pending = nil
    }
}

/// Разделяет приём команды и публикацию, после которой можно создать подписку.
private actor DelayedChatRetry {
    let requested = XCTestExpectation(description: "Ядро получило команду повтора")
    private var publication: CheckedContinuation<Void, Never>?

    func waitForPublication() async {
        await withCheckedContinuation { continuation in
            publication = continuation
            requested.fulfill()
        }
    }

    func publish() {
        publication?.resume()
        publication = nil
    }
}
