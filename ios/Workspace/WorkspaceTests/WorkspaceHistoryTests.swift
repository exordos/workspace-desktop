import Foundation
import Observation
import os
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceHistoryTests: XCTestCase {
    func testVisibilityPublishesOnlyChangedCallRows() {
        let visibility = WorkspaceHistoryVisibility()
        var call = row("call")
        call.callID = UUID().uuidString
        let history = WorkspaceHistoryRows([row("first"), row("second"), call])
        let changes = OSAllocatedUnfairLock(initialState: 0)
        withObservationTracking {
            _ = visibility.callIDs
        } onChange: {
            changes.withLock { $0 += 1 }
        }

        visibility.update(["first"], history: history)
        visibility.update(["second"], history: history)
        XCTAssertEqual(changes.withLock { $0 }, 0)
        XCTAssertTrue(visibility.contains("second"))

        visibility.update(["second", "call"], history: history)
        XCTAssertEqual(changes.withLock { $0 }, 1)
        XCTAssertEqual(visibility.callIDs, ["call"])
        visibility.clear()
        XCTAssertTrue(visibility.ids.isEmpty)
        XCTAssertTrue(visibility.callIDs.isEmpty)
    }

    func testVisibilityRefreshRemovesUnavailableCall() {
        let visibility = WorkspaceHistoryVisibility()
        var call = row("call")
        call.callID = UUID().uuidString
        visibility.update(["call"], history: WorkspaceHistoryRows([call]))
        call.protection = .locked
        visibility.refreshCalls(history: WorkspaceHistoryRows([call]))
        XCTAssertTrue(visibility.callIDs.isEmpty)
        XCTAssertTrue(visibility.contains("call"))
    }

    func testMediaEligibilityKeepsPartialRowsAndPreparesNearbyPhotos() {
        let size = CGSize(width: 100, height: 100)
        let partial = CGRect(x: 0, y: 99, width: 100, height: 200)
        let nearby = CGRect(x: 0, y: 180, width: 100, height: 50)
        XCTAssertTrue(WorkspaceHistoryFrames.mediaEligible(partial, size: size, photo: false))
        XCTAssertFalse(WorkspaceHistoryFrames.visible(["row": partial], in: size).contains("row"))
        XCTAssertTrue(WorkspaceHistoryFrames.mediaEligible(nearby, size: size, photo: true))
        XCTAssertFalse(WorkspaceHistoryFrames.mediaEligible(nearby, size: size, photo: false))
    }

    func testHistoryIndexTracksPrependAndAccessLoss() async throws {
        let feed = HistoryTestFeed()
        let model = WorkspaceHistoryModel(route: route(), source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()
        let recent = row("recent")
        feed.send(.init(route: route(), status: .ready, older: .available, composer: .ready, rows: [recent]))
        try await feed.waitUntilWaiting()
        let revision = model.displayRevision
        XCTAssertEqual(model.displayHistory.indices["recent"], 0)

        feed.send(.init(route: route(), status: .ready, older: .available, composer: .ready, rows: [recent]))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.displayRevision, revision)

        feed.send(.init(route: route(), status: .ready, older: .end, composer: .ready, rows: [row("older"), recent]))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.displayHistory.indices["recent"], 1)
        XCTAssertEqual(model.displayHistory["older"]?.id, "older")

        feed.send(.init(route: route(), status: .accessLost, older: .end, composer: .unavailable, rows: []))
        await task.value
        XCTAssertTrue(model.displayHistory.rows.isEmpty)
    }

    func testNativeCallCardIdentity() {
        let meet = UUID().uuidString
        var incoming = row("incoming")
        XCTAssertNil(incoming.nativeCallID)
        incoming.callID = meet
        XCTAssertEqual(incoming.nativeCallID, meet)

        var outgoing = WorkspaceHistoryRow(id: "outgoing", body: "", sentAt: nil, direction: .outgoing, delivery: .confirmed)
        outgoing.callID = meet
        XCTAssertEqual(outgoing.nativeCallID, meet)

        incoming.protection = .locked
        XCTAssertNil(incoming.nativeCallID)
        outgoing.callID = "not-a-uuid"
        XCTAssertNil(outgoing.nativeCallID)
        let pending = WorkspaceHistoryRow(id: "pending", callID: meet, body: "", sentAt: nil, direction: .incoming, delivery: .waiting)
        XCTAssertNil(pending.nativeCallID)
    }

    func testHistoryViewportExcludesOffscreenAndPrefetchedRows() {
        let frames: [String: CGRect] = [
            "above": .init(x: 0, y: -50, width: 10, height: 50),
            "partial": .init(x: 0, y: -25, width: 10, height: 30),
            "visible": .init(x: 0, y: 20, width: 10, height: 50),
            "tall": .init(x: 0, y: -100, width: 10, height: 200),
            "below": .init(x: 0, y: 150, width: 10, height: 50)
        ]
        XCTAssertEqual(
            WorkspaceHistoryFrames.visible(frames, in: .init(width: 100, height: 100)),
            ["visible", "tall"]
        )
    }

    func testDirectMentionMobileSnapshotKeepsOnlyMatchingRoute() async throws {
        let owner = OwnerContext(accountId: "current", organizationId: "org", server: "https://example.test", projectId: "project", userId: "user")
        let expected = WorkspaceHistoryRoute(scopeID: route().scopeID, chatID: .init(rawValue: "chat"), expectedTopicID: UUID())
        func mobile(_ owner: OwnerContext, _ chat: String) -> MobileHistorySnapshot {
            .init(owner: owner, generation: 1, chatId: chat, topicId: nil, status: .ready, replyTopic: nil, composer: .ready, protectedChat: nil, older: .end, olderRevision: 0, quickReactions: [], rows: [], firstUnreadPosition: nil)
        }
        let accepted = try XCTUnwrap(WorkspaceHistorySnapshot(mobile: mobile(owner, "chat"), expectedRoute: expected))
        XCTAssertEqual(accepted.route, expected)
        let otherOwner = OwnerContext(accountId: "other", organizationId: "org", server: "https://example.test", projectId: "project", userId: "user")
        XCTAssertNotEqual(WorkspaceHistorySnapshot(mobile: mobile(otherOwner, "chat"), expectedRoute: expected)?.route, expected)
        XCTAssertNotEqual(WorkspaceHistorySnapshot(mobile: mobile(owner, "other"), expectedRoute: expected)?.route, expected)
        let direct = route()
        XCTAssertEqual(WorkspaceHistorySnapshot(mobile: mobile(owner, "chat"), expectedRoute: direct)?.route, direct)

        let feed = HistoryTestFeed()
        let model = WorkspaceHistoryModel(route: expected, source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()
        feed.send(accepted)
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.status, .ready)
    }

    func testMentionRequestsExactMessageOnlyInReadyHistory() async throws {
        let requested = OSAllocatedUnfairLock(initialState: [String]())
        let feed = HistoryTestFeed(openMentionPosition: { id in
            requested.withLock { $0.append(id) }
            return nil
        })
        let model = WorkspaceHistoryModel(route: route(), source: feed.source)
        await model.openMentionPosition("before-ready")
        let observation = observe(model)
        defer { observation.cancel() }
        try await feed.waitUntilWaiting()
        feed.send(.init(route: route(), status: .ready, older: .end, composer: .ready, rows: []))
        try await feed.waitUntilWaiting()
        await model.openMentionPosition("exact-mention")
        XCTAssertEqual(requested.withLock { $0 }, ["exact-mention"])
        XCTAssertNotNil(model.firstUnreadMessage)
    }

    func testKeyRequestStateUsesExactKeyTopicAndRequest() async throws {
        let feed = HistoryTestFeed()
        let model = WorkspaceHistoryModel(route: route(), source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()
        var locked = row("locked")
        locked.protection = .locked
        locked.protectionKeyID = "key"
        locked.protectionTopicID = "topic"
        var request = row("request")
        request.protection = .keyRequested
        request.protectionKeyID = "key"
        request.protectionTopicID = "topic"
        request.keyRequestID = "request"
        var rejection = row("rejection")
        rejection.protection = .keyRejected
        rejection.keyRequestID = "another-request"
        feed.send(.init(route: route(), status: .ready, older: .end, composer: .encryptedLocked,
                        rows: [locked, request, rejection], protectedChat: true))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.displayRows.first?.keyRequestState, .requested)
        rejection.keyRequestID = "request"
        feed.send(.init(route: route(), status: .ready, older: .end, composer: .encryptedLocked,
                        rows: [locked, request, rejection], protectedChat: true))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.displayRows.first?.keyRequestState, .rejected)
        request.protectionTopicID = "other-topic"
        feed.send(.init(route: route(), status: .ready, older: .end, composer: .encryptedLocked,
                        rows: [locked, request, rejection], protectedChat: true))
        try await feed.waitUntilWaiting()
        XCTAssertEqual(model.displayRows.first?.keyRequestState, WorkspaceHistoryRow.KeyRequestState.none)
    }

    func testProtectedPanelRemainsAvailableAfterTemporaryFailure() async throws {
        let calls = OSAllocatedUnfairLock(initialState: 0)
        let protected = WorkspaceProtectedChatSource(
            info: {
                let count = calls.withLock { $0 += 1; return $0 }
                if count == 1 { throw HistoryTestError.offline }
                return MobileProtectedChatInfo(currentKeyId: "key", canRotate: false, keys: [], requests: [])
            },
            respond: { _, _ in [] }, rotate: { _ in }, remove: { _ in }, requestCurrent: {}
        )
        let feed = HistoryTestFeed(protectedChat: protected)
        let model = WorkspaceHistoryModel(route: route(), source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()
        feed.send(.init(route: route(), status: .ready, older: .end, composer: .encryptedLocked,
                        rows: [], protectedChat: true))
        try await feed.waitUntilWaiting()
        XCTAssertTrue(model.protectedAvailable)
        await model.loadProtectedInfo()
        XCTAssertTrue(model.protectedAvailable)
        XCTAssertTrue(model.protectedInfoFailed)
        await model.loadProtectedInfo()
        XCTAssertEqual(model.protectedInfo?.currentKeyId, "key")
        XCTAssertFalse(model.protectedInfoFailed)
        feed.send(.init(route: route(), status: .accessLost, older: .end, composer: .unavailable, rows: []))
        await task.value
        XCTAssertFalse(model.protectedAvailable)
        XCTAssertNil(model.protectedInfo)
        XCTAssertFalse(model.protectedBusy)
    }

    func testReadReportChecksCurrentRowsAndCanBeWithdrawn() async throws {
        let reports = OSAllocatedUnfairLock(initialState: [[String]?]())
        let feed = HistoryTestFeed(reportVisibleRows: { ids in reports.withLock { $0.append(ids) } })
        let model = WorkspaceHistoryModel(route: route(), source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()

        var visible = row("visible")
        visible.unread = true
        var offscreen = row("offscreen")
        offscreen.unread = true
        let sent = WorkspaceHistoryRow(
            id: "sending", body: "Queued", sentAt: nil, direction: .outgoing, delivery: .sending, unread: true
        )
        feed.send(.init(
            route: route(), status: .ready, older: .end, composer: .ready,
            rows: [visible, offscreen, row("already-read"), sent]
        ))
        try await feed.waitUntilWaiting()
        model.reportVisibleRows(["visible", "already-read", "sending", "earlier-screen"])
        model.reportVisibleRows([])
        model.reportVisibleRows(nil)
        XCTAssertEqual(reports.withLock { $0 }, [["visible"], [], nil])

        feed.send(.init(route: route(), status: .accessLost, older: .end, composer: .unavailable, rows: []))
        await task.value
        model.reportVisibleRows(["visible"])
        XCTAssertEqual(reports.withLock { $0 }, [["visible"], [], nil])
    }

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

    func testDraftDestinationChangeResavesEditsMadeDuringRevalidation() async {
        let composer = WorkspaceTextComposerModel(route: route())
        let writes = OSAllocatedUnfairLock(initialState: [String]())
        let started = XCTestExpectation(description: "Отправка ждёт подтверждения назначения")
        var revalidate: CheckedContinuation<Void, Never>?
        composer.bindDraftSource(.init(
            load: { completion in MainActor.assumeIsolated { completion(.success(nil)) } },
            save: { text, _, completion in
                let version = writes.withLock { values in
                    values.append(text)
                    return UInt64(values.count)
                }
                MainActor.assumeIsolated { completion(.success(.init(id: "draft", version: version))) }
            },
            send: { _, _, _ in throw WorkspaceTextComposerFailure.unavailable }
        ))
        composer.updateAvailability(.ready)
        composer.edit("Первый текст")
        let submission = Task {
            await composer.submit(
                sendDraft: { _, _, _ in
                    await withCheckedContinuation { reply in
                        revalidate = reply
                        started.fulfill()
                    }
                    throw WorkspaceTextComposerFailure.draftDestinationChanged
                },
                sendText: { _ in XCTFail("Ожидалась отправка с версией"); return "" }
            )
        }
        await fulfillment(of: [started], timeout: 1)
        composer.edit("Новый текст")
        XCTAssertEqual(writes.withLock { $0 }, ["Первый текст", "Новый текст"])
        revalidate?.resume()
        await submission.value
        XCTAssertEqual(writes.withLock { $0 }, ["Первый текст", "Новый текст", "Новый текст"])
        XCTAssertEqual(composer.draft, "Новый текст")
        XCTAssertTrue(composer.canSubmit)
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

    func testDeleteUsesCurrentConfirmedRowAndWaitsForSnapshot() async throws {
        let route = route()
        let feed = HistoryTestFeed()
        let model = WorkspaceHistoryModel(route: route, source: feed.source)
        let observation = observe(model)
        defer { observation.cancel() }
        try await feed.waitUntilWaiting()

        let own = WorkspaceHistoryRow(
            id: "own", body: "Original", sentAt: nil, direction: .outgoing,
            delivery: .confirmed, deletable: true
        )
        let unsent = WorkspaceHistoryRow(
            id: "unsent", body: "Queued", sentAt: nil, direction: .outgoing,
            delivery: .sending, deletable: true
        )
        let incoming = row("incoming")
        feed.send(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [own, incoming, unsent]))
        try await feed.waitUntilWaiting()

        XCTAssertNil(model.actions(for: unsent))
        XCTAssertNil(model.actions(for: incoming)?.deleteRequest)
        let request = try XCTUnwrap(model.actions(for: own)?.deleteRequest)
        let wrongRoute = try XCTUnwrap(own.actions(in: self.route(generation: 2), enabled: true)?.deleteRequest)
        await model.perform(wrongRoute)
        var calls = await feed.commands.deletedIDs
        XCTAssertTrue(calls.isEmpty)

        await model.perform(request)
        calls = await feed.commands.deletedIDs
        XCTAssertEqual(calls, ["own"])
        XCTAssertTrue(model.rows.contains(own))

        feed.send(.init(route: route, status: .ready, older: .end, composer: .ready, rows: [incoming, unsent]))
        try await feed.waitUntilWaiting()
        await model.perform(request)
        calls = await feed.commands.deletedIDs
        XCTAssertEqual(calls, ["own"])
        XCTAssertFalse(model.rows.contains(own))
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
    let openMentionPosition: (@Sendable (String) async throws -> String?)?
    let reportVisibleRows: @Sendable ([String]?) -> Void
    let startUpload: WorkspaceAttachmentDraftModel.StartUpload?
    let receivedAttachmentPreview: WorkspaceReceivedAttachmentPreviewSource?
    let protectedChat: WorkspaceProtectedChatSource?

    init(
        commands: HistoryTestCommands = HistoryTestCommands(),
        reportVisibleRows: @escaping @Sendable ([String]?) -> Void = { _ in },
        startUpload: WorkspaceAttachmentDraftModel.StartUpload? = nil,
        receivedAttachmentPreview: WorkspaceReceivedAttachmentPreviewSource? = nil,
        protectedChat: WorkspaceProtectedChatSource? = nil,
        openMentionPosition: (@Sendable (String) async throws -> String?)? = nil
    ) {
        self.commands = commands
        self.openMentionPosition = openMentionPosition
        self.reportVisibleRows = reportVisibleRows
        self.startUpload = startUpload
        self.receivedAttachmentPreview = receivedAttachmentPreview
        self.protectedChat = protectedChat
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
                protectedChat: protectedChat,
                reportVisibleRows: reportVisibleRows,
                openMentionPosition: openMentionPosition,
                toggleReaction: { await commands.toggleReaction($0, $1) },
                startAttachmentUpload: startUpload,
                receivedAttachmentPreview: receivedAttachmentPreview,
                editText: { await commands.editText($0, $1, $2, $3) },
                deleteMessage: { await commands.deleteMessage($0) }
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
    private(set) var deletedIDs: [String] = []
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

    func deleteMessage(_ id: String) {
        deletedIDs.append(id)
    }

    func sendText(_ markdown: String) -> String {
        queuedText = markdown
        return "queued-id"
    }

    private var allowsLoads = false

    /// Позволяет тесту проверить успешную постановку команды.
    func allowLoads() { allowsLoads = true }

    func loadOlder() throws {
        loadCount += 1
        if !allowsLoads { throw HistoryTestError.offline }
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

extension WorkspaceHistoryTests {
    /// Проверяет раннюю загрузку и остановку при недоступной странице.
    func testOlderTriggerUsesViewportDistance() {
        XCTAssertFalse(OlderTrigger(top: -801, height: 800, firstID: "a", enabled: true).shouldLoad)
        XCTAssertTrue(OlderTrigger(top: -800, height: 800, firstID: "a", enabled: true).shouldLoad)
        XCTAssertTrue(OlderTrigger(top: 0, height: 800, firstID: "a", enabled: true).shouldLoad)
        XCTAssertFalse(OlderTrigger(top: 0, height: 800, firstID: "a", enabled: false).shouldLoad)
        XCTAssertFalse(OlderTrigger(top: nil, height: 800, firstID: nil, enabled: true).shouldLoad)
    }
}

extension WorkspaceHistoryTests {
    /// Проверяет повторный запрос после смены края без новых видимых строк.
    func testOlderRequestsWaitForNewEdgeRevision() async throws {
        let route = route()
        let feed = HistoryTestFeed()
        await feed.commands.allowLoads()
        let model = WorkspaceHistoryModel(route: route, source: feed.source)
        let task = observe(model)
        defer { task.cancel() }
        try await feed.waitUntilWaiting()
        var page = WorkspaceHistorySnapshot(route: route, status: .ready, older: .available, composer: .ready, rows: [])
        page.olderRevision = 1
        feed.send(page)
        try await feed.waitUntilWaiting()
        model.loadOlder()
        await model.run(.loadOlder)
        model.loadOlder()
        XCTAssertNil(model.command)
        page.olderRevision = 2
        feed.send(page)
        try await feed.waitUntilWaiting()
        model.loadOlder()
        await model.run(.loadOlder)
        model.loadOlder()
        XCTAssertNil(model.command)
        page.olderRevision = 3
        feed.send(page)
        try await feed.waitUntilWaiting()
        model.loadOlder()
        await model.run(.loadOlder)
        let count = await feed.commands.loadCount
        XCTAssertEqual(count, 3)
    }
}

/// Проверяет разметку и сброс данных отдельного пузыря истории.
@MainActor
final class WorkspaceHistoryRenderCacheTests: XCTestCase {
    func testMarkdownAndLinksKeepOriginalAttributes() {
        let cache = WorkspaceHistoryRenderCache()
        let text = "**Hello** https://example.com/path and [link](https://example.org)"
        cache.prepare(WorkspaceHistoryRow(id: "message", body: text, sentAt: nil, direction: .incoming, delivery: .confirmed))
        XCTAssertTrue(cache.cachingEnabled)
        let first = cache.messageText(text)
        XCTAssertEqual(first, workspaceMessageText(text))
        XCTAssertEqual(cache.messageText(text), first)
        XCTAssertEqual(cache.textKey, text)
        XCTAssertTrue(first.runs.contains { $0.link?.host == "example.com" })
        XCTAssertTrue(first.runs.contains { $0.link?.host == "example.org" })
    }

    func testEditedAndProtectedMessagesReplaceCachedContent() {
        let cache = WorkspaceHistoryRenderCache()
        var row = WorkspaceHistoryRow(id: "message", body: "old", sentAt: nil, direction: .incoming, delivery: .confirmed)
        cache.prepare(row)
        XCTAssertEqual(cache.messageText(row.body), AttributedString("old"))
        row = WorkspaceHistoryRow(id: "message", body: "new", sentAt: nil, direction: .incoming, delivery: .confirmed)
        cache.prepare(row)
        XCTAssertEqual(cache.messageText(row.body), AttributedString("new"))
        row.protection = .locked
        cache.prepare(row)
        XCTAssertNil(cache.textKey)
        XCTAssertNil(cache.pollKey)
        row.protection = .decrypted
        cache.prepare(row)
        XCTAssertFalse(cache.cachingEnabled)
        XCTAssertEqual(cache.messageText("decrypted"), AttributedString("decrypted"))
        XCTAssertNil(cache.poll(json: "decrypted"))
        XCTAssertNil(cache.textKey)
        XCTAssertNil(cache.pollKey)
    }

    func testPollAndNonPollAreRefreshedAfterEdit() {
        let cache = WorkspaceHistoryRenderCache()
        let poll = #"{"kind":"poll","questions":[{"uuid":"q","text":"Question","options":[{"uuid":"a","text":"Answer"}]}],"multiple_answers":false,"_poll_state":{"is_closed":false}}"#
        func prepare(_ body: String) {
            cache.prepare(WorkspaceHistoryRow(id: "message", body: body, sentAt: nil, direction: .incoming, delivery: .confirmed))
        }
        prepare("plain text")
        XCTAssertNil(cache.poll(json: "plain text"))
        XCTAssertEqual(cache.pollKey, "plain text")
        prepare(poll)
        XCTAssertNil(cache.pollKey)
        XCTAssertEqual(cache.poll(json: poll)?.questions.first?.uuid, "q")
        XCTAssertEqual(cache.poll(json: poll)?.canVote, true)
        prepare("edited")
        XCTAssertNil(cache.poll(json: "edited"))
    }
}
