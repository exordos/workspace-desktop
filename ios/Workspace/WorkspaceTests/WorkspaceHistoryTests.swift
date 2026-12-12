import Foundation
import os
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceHistoryTests: XCTestCase {
    func testOnlyExactRouteUpdatesRowsAndAccessLostClearsHistory() async throws {
        let route = route()
        let feed = HistoryTestFeed()
        let model = WorkspaceHistoryModel(route: route, source: feed.source)
        let task = observe(model)
        defer { task.cancel() }

        try await feed.waitUntilWaiting()
        for other in [
            self.route(account: "other"),
            self.route(generation: 2),
            self.route(chatID: "other")
        ] {
            feed.send(.init(route: other, status: .ready, older: .end, composer: .ready, rows: [row("private")]))
            try await feed.waitUntilWaiting()
            XCTAssertEqual(model.status, .loading)
            XCTAssertTrue(model.rows.isEmpty)
        }

        feed.send(.init(route: route, status: .ready, older: .available, composer: .ready, rows: [row("current")]))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.rows.map(\.id), ["current"])
        model.composer.edit("Exact text")
        await model.composer.submit(sendText: model.sendText)
        let queuedText = await feed.commands.queuedText
        XCTAssertEqual(queuedText, "Exact text")
        XCTAssertTrue(model.composer.draft.isEmpty)
        XCTAssertEqual(model.rows.map(\.id), ["current"])
        model.composer.edit("Unsent draft")

        feed.send(.init(route: route, status: .accessLost, older: .available, composer: .ready, rows: [row("private")]))
        await task.value
        XCTAssertEqual(model.status, .accessLost)
        XCTAssertEqual(model.composer.availability, .unavailable)
        XCTAssertTrue(model.composer.draft.isEmpty)
        XCTAssertEqual(model.older, .end)
        XCTAssertTrue(model.rows.isEmpty)
        model.retry()
        XCTAssertNil(model.command)
    }

    func testAttachmentTargetFollowsAuthoritativeHistoryPage() async throws {
        let route = route()
        let attachment = WorkspaceReceivedAttachment(id: "file", displayName: "Project brief.txt")
        let feed = HistoryTestFeed(receivedAttachmentPreview: .init(acquire: { _ in
            throw WorkspaceMessageActionFailure.unavailable
        }))
        let model = WorkspaceHistoryModel(route: route, source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()

        var withFile = row("message")
        withFile.receivedAttachments = [attachment]
        model.openReceivedAttachment(attachment, in: withFile)
        XCTAssertNil(model.receivedAttachmentPreview?.presentation)

        feed.send(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [withFile]))
        try await feed.waitUntilWaiting()
        model.openReceivedAttachment(attachment, in: withFile)
        XCTAssertEqual(model.receivedAttachmentPreview?.presentation?.target.messageID, withFile.id)

        feed.send(.init(route: self.route(generation: 2), status: .ready, older: .end, composer: .ready, rows: []))
        try await feed.waitUntilWaiting()
        XCTAssertNotNil(model.receivedAttachmentPreview?.presentation)

        feed.send(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [row(withFile.id)]))
        try await feed.waitUntilWaiting()
        XCTAssertNil(model.receivedAttachmentPreview?.presentation)
        model.openReceivedAttachment(attachment, in: withFile)
        XCTAssertNil(model.receivedAttachmentPreview?.presentation)
    }

    func testOlderFailureRetainsRowsAndRetryAppliesChronologicalPage() async throws {
        let route = route()
        let commands = HistoryTestCommands()
        let feed = HistoryTestFeed(commands: commands)
        let model = WorkspaceHistoryModel(route: route, source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()

        feed.send(.init(route: route, status: .ready, older: .available, composer: .ready, rows: [row("latest")]))
        try await feed.waitUntilWaiting()
        model.loadOlder()
        model.loadOlder()
        await model.run(.loadOlder)
        let loadCount = await commands.loadCount
        XCTAssertEqual(loadCount, 1)
        XCTAssertEqual(model.status, .failed)
        XCTAssertEqual(model.rows.map(\.id), ["latest"])

        model.retry()
        await model.run(.retry)
        let retryCount = await commands.retryCount
        XCTAssertEqual(retryCount, 1)
        feed.send(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [row("older"), row("latest")]))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.rows.map(\.id), ["older", "latest"])
        model.loadOlder()
        XCTAssertNil(model.command)
    }

    func testOlderFailureKeepsReadyAttachmentAndReusesUpload() async throws {
        let route = route()
        let cancellations = OSAllocatedUnfairLock(initialState: 0)
        let uploads = OSAllocatedUnfairLock(initialState: 0)
        let feed = HistoryTestFeed(startUpload: { _ in
            uploads.withLock { $0 += 1 }
            return .init(
                next: { .ready },
                cancel: { cancellations.withLock { $0 += 1 } },
                send: { _ in "queued-from-upload" }
            )
        })
        let model = WorkspaceHistoryModel(route: route, source: feed.source)
        let observation = observe(model)
        defer { observation.cancel() }
        try await feed.waitUntilWaiting()
        let ready = WorkspaceHistorySnapshot(
            route: route, status: .ready, older: .available, composer: .ready, rows: [row("latest")]
        )
        feed.send(ready)
        try await feed.waitUntilWaiting()

        let source = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data([1]).write(to: source)
        defer { try? FileManager.default.removeItem(at: source) }
        let attachment = try XCTUnwrap(model.attachment)
        let selection = try XCTUnwrap(attachment.beginSelection())
        await attachment.stageSelection(source, selection: selection)
        let staged = try XCTUnwrap(attachment.draft)
        XCTAssertTrue(attachment.isReady)

        model.loadOlder()
        await model.run(.loadOlder)
        feed.send(.init(route: route, status: .failed, older: .available, composer: .ready, rows: ready.rows))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.status, .failed)
        XCTAssertFalse(attachment.isAvailable)
        XCTAssertEqual(attachment.draft?.id, staged.id)
        XCTAssertTrue(attachment.isReady)
        XCTAssertTrue(FileManager.default.fileExists(atPath: staged.fileURL.path))
        XCTAssertEqual(cancellations.withLock { $0 }, 0)
        do {
            _ = try await attachment.send("Held")
            XCTFail("Отправка должна ждать восстановления истории")
        } catch {
            XCTAssertEqual(error as? WorkspaceTextComposerFailure, .unavailable)
        }

        model.retry()
        await model.run(.retry)
        feed.send(ready)
        try await feed.waitUntilWaiting()
        let queuedID = try await attachment.send("Caption")
        XCTAssertEqual(queuedID, "queued-from-upload")
        XCTAssertEqual(uploads.withLock { $0 }, 1)
        XCTAssertEqual(cancellations.withLock { $0 }, 0)
        XCTAssertNil(attachment.draft)
    }

    func testReadyPageWithoutVisibleRowsCanRequestOlderMessages() async throws {
        let route = route()
        let feed = HistoryTestFeed()
        let model = WorkspaceHistoryModel(route: route, source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()

        feed.send(.init(route: route, status: .ready, older: .available, composer: .ready, rows: []))
        try await feed.waitUntilWaiting()
        XCTAssertTrue(model.rows.isEmpty)
        model.loadOlder()
        XCTAssertEqual(model.command, .loadOlder)
        await model.run(.loadOlder)
        let loadCount = await feed.commands.loadCount
        XCTAssertEqual(loadCount, 1)
        XCTAssertEqual(model.status, .failed)
        XCTAssertEqual(model.older, .available)
    }

    func testCancelClosesSubscriptionAndDropsLatePage() async {
        let route = route()
        let late = LateHistoryPage()
        let closed = XCTestExpectation(description: "Отмена закрыла ожидающую подписку")
        closed.assertForOverFulfill = false
        let model = WorkspaceHistoryModel(
            route: route,
            source: .init(subscribe: {
                .init(next: { await late.next() }, close: { closed.fulfill() }, loadOlder: {}, retry: {}, sendText: { _ in throw HistoryTestError.closed })
            })
        )

        let task = observe(model)
        await fulfillment(of: [late.waiting], timeout: 2)
        task.cancel()
        await fulfillment(of: [closed], timeout: 2)
        await late.finish(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [row("late")]))
        await task.value
        XCTAssertEqual(model.status, .loading)
        XCTAssertTrue(model.rows.isEmpty)
    }

    func testMessageActionsUseCurrentRouteAndWaitForObservedRows() async throws {
        let route = route()
        let feed = HistoryTestFeed()
        let model = WorkspaceHistoryModel(route: route, source: feed.source)
        let observation = observe(model)
        defer { observation.cancel() }
        try await feed.waitUntilWaiting()

        let emoji = WorkspaceMessageReactionEmoji(serverID: "thumbs_up")
        let current = WorkspaceHistoryRow(
            id: "message", body: "Original", sentAt: nil, direction: .outgoing, delivery: .confirmed,
            reactions: [.init(emoji: emoji, count: 2, isOwn: false)], editable: true, updatedAt: "first"
        )
        let unsent = WorkspaceHistoryRow(
            id: "unsent", body: "Queued", sentAt: nil, direction: .outgoing, delivery: .sending
        )
        feed.send(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [current, unsent]))
        try await feed.waitUntilWaiting()
        XCTAssertNil(model.actions(for: unsent))
        let actions = try XCTUnwrap(model.actions(for: current))
        let wrongRoute = try XCTUnwrap(current.actions(in: self.route(generation: 2), enabled: true)?.toggle(emoji))
        await model.perform(wrongRoute)
        var calls = await feed.commands.reactionCalls
        XCTAssertTrue(calls.isEmpty)

        let reaction = try XCTUnwrap(actions.toggle(emoji))
        let pending = Task { await model.perform(reaction) }
        await fulfillment(of: [feed.commands.reactionStarted], timeout: 2)
        XCTAssertTrue(actions.isReactionPending(emoji.id, in: model.pendingActions))
        XCTAssertEqual(model.rows.first?.reactions.first?.count, 2)
        await model.perform(reaction)
        await feed.commands.finishReaction()
        await pending.value
        calls = await feed.commands.reactionCalls
        XCTAssertEqual(calls, ["message/thumbs_up"])
        XCTAssertEqual(model.rows.first?.reactions.first?.count, 2)

        var reacted = current
        reacted.reactions = [.init(emoji: emoji, count: 3, isOwn: true)]
        feed.send(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [reacted]))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.rows.first?.reactions.first?.count, 3)
        XCTAssertEqual(model.rows.first?.reactions.first?.isOwn, true)

        model.composer.edit("Unsent draft")
        let edit = try XCTUnwrap(actions.editRequest)
        await model.perform(edit)
        XCTAssertEqual(model.editMode?.text, "Original")
        model.updateEditText("Discarded edit")
        model.cancelEdit()
        XCTAssertEqual(model.composer.draft, "Unsent draft")
        await model.perform(edit)
        model.updateEditText("Replacement")
        await model.saveEdit()
        let recordedEdit = await feed.commands.savedEdit
        XCTAssertEqual(recordedEdit, ["message", "Original", "first", "Replacement"])
        XCTAssertNil(model.editMode)
        XCTAssertEqual(model.composer.draft, "Unsent draft")
        XCTAssertEqual(model.rows.first?.body, "Original")

        await model.perform(edit)
        model.updateEditText("Another change")
        reacted.updatedAt = "second"
        feed.send(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [reacted]))
        try await feed.waitUntilWaiting()
        await model.saveEdit()
        XCTAssertEqual(model.actionFailure, .stale)
        XCTAssertEqual(model.editMode?.text, "Another change")
    }

    private func observe(_ model: WorkspaceHistoryModel) -> Task<Void, Never> {
        let attempt = model.attempt
        return Task { await model.observe(attempt: attempt) }
    }

    private func route(account: String = "current", generation: UInt64 = 1, chatID: String = "chat")
        -> WorkspaceHistoryRoute
    {
        .init(
            scopeID: .init(owner: .init(
                accountID: account,
                organizationID: "org",
                server: "https://example.test",
                projectID: "project",
                userID: "user"
            ), generation: generation),
            chatID: .init(rawValue: chatID)
        )
    }

    private func row(_ id: String) -> WorkspaceHistoryRow {
        .init(id: id, body: "Message", sentAt: nil, direction: .incoming, delivery: .confirmed)
    }
}

/// Подтверждает, что модель применила прошлый снимок, запросив следующий.
private struct HistoryTestFeed: Sendable {
    private let events = AsyncStream<WorkspaceHistorySnapshot>.makeStream()
    private let requests = AsyncStream<Void>.makeStream()
    let commands: HistoryTestCommands
    let startUpload: WorkspaceAttachmentDraftModel.StartUpload?
    let receivedAttachmentPreview: WorkspaceReceivedAttachmentPreviewSource?

    init(
        commands: HistoryTestCommands = HistoryTestCommands(),
        startUpload: WorkspaceAttachmentDraftModel.StartUpload? = nil,
        receivedAttachmentPreview: WorkspaceReceivedAttachmentPreviewSource? = nil
    ) {
        self.commands = commands
        self.startUpload = startUpload
        self.receivedAttachmentPreview = receivedAttachmentPreview
    }

    var source: WorkspaceHistorySource {
        .init(attachmentPolicy: startUpload.map { _ in .init(maxBytes: 16) }, subscribe: {
            .init(
                next: {
                    requests.continuation.yield()
                    var iterator = events.stream.makeAsyncIterator()
                    return await iterator.next()
                },
                close: {
                    events.continuation.finish()
                    requests.continuation.finish()
                },
                loadOlder: { try await commands.loadOlder() },
                retry: { await commands.retry() },
                sendText: { await commands.sendText($0) },
                toggleReaction: { await commands.toggleReaction($0, $1) },
                startAttachmentUpload: startUpload,
                receivedAttachmentPreview: receivedAttachmentPreview,
                editText: { await commands.editText($0, $1, $2, $3) }
            )
        })
    }

    func send(_ snapshot: WorkspaceHistorySnapshot) {
        events.continuation.yield(snapshot)
    }

    func waitUntilWaiting() async throws {
        try await withThrowingTaskGroup(of: Void.self) { group in
            group.addTask {
                var iterator = requests.stream.makeAsyncIterator()
                guard await iterator.next() != nil else { throw HistoryTestError.closed }
            }
            group.addTask {
                try await Task.sleep(for: .seconds(2))
                throw HistoryTestError.timedOut
            }
            defer { group.cancelAll() }
            _ = try await group.next()
        }
    }
}

private enum HistoryTestError: Error {
    case offline
    case closed
    case timedOut
}

private actor HistoryTestCommands {
    private(set) var loadCount = 0
    private(set) var retryCount = 0
    private(set) var queuedText: String?
    private(set) var reactionCalls: [String] = []
    private(set) var savedEdit: [String?]?
    let reactionStarted = XCTestExpectation(description: "Действие передали подписке")
    private var reactionReply: CheckedContinuation<Void, Never>?

    func toggleReaction(_ id: String, _ emojiID: String) async {
        reactionCalls.append("\(id)/\(emojiID)")
        if reactionCalls.count == 1 {
            await withCheckedContinuation { reply in
                reactionReply = reply
                reactionStarted.fulfill()
            }
        }
    }

    func finishReaction() {
        reactionReply?.resume()
        reactionReply = nil
    }

    func editText(_ id: String, _ original: String, _ version: String?, _ text: String) {
        savedEdit = [id, original, version, text]
    }

    func sendText(_ markdown: String) -> String {
        queuedText = markdown
        return "queued-id"
    }

    func loadOlder() throws {
        loadCount += 1
        throw HistoryTestError.offline
    }

    func retry() {
        retryCount += 1
    }
}

/// Возвращает уже ожидающий ответ даже после закрытия подписки.
private actor LateHistoryPage {
    let waiting = XCTestExpectation(description: "Подписка ждёт позднюю страницу")
    private var pending: CheckedContinuation<WorkspaceHistorySnapshot?, Never>?
    private var buffered: WorkspaceHistorySnapshot?

    func next() async -> WorkspaceHistorySnapshot? {
        await withCheckedContinuation { continuation in
            pending = continuation
            waiting.fulfill()
            if let buffered { finish(buffered) }
        }
    }

    func finish(_ snapshot: WorkspaceHistorySnapshot) {
        buffered = snapshot
        pending?.resume(returning: snapshot)
        pending = nil
    }
}
