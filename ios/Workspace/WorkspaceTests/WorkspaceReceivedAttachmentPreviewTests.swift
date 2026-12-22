import Foundation
import UIKit
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceReceivedAttachmentPreviewTests: XCTestCase {
    func testOnlyExactVisibleTargetOpens() {
        let expected = target()
        let model = model(for: expected.route)
        model.synchronize(visibleTargets: [expected])
        model.open(expected)
        XCTAssertNil(model.presentation)

        model.setAccess(true)
        for other in [
            target(account: "other"),
            target(generation: 2),
            target(chat: "other"),
            target(message: "other"),
            target(reference: "other")
        ] {
            model.open(other)
            XCTAssertNil(model.presentation)
        }

        model.open(expected)
        XCTAssertEqual(model.presentation?.target, expected)
        XCTAssertEqual(model.presentation?.phase, .loading)
        model.synchronize(visibleTargets: [])
        XCTAssertNil(model.presentation)
        model.open(expected)
        XCTAssertNil(model.presentation)
    }

    func testLateLeaseAfterRevocationIsCleanedAndNeverShown() async throws {
        let target = target()
        let attempt = PreviewTestAttempt()
        let model = WorkspaceReceivedAttachmentPreviewModel(route: target.route, source: attempt.source)
        model.synchronize(visibleTargets: [target])
        model.setAccess(true)
        model.open(target)
        await fulfillment(of: [attempt.started, attempt.watching], timeout: 2)
        attempt.revoke()
        try await waitUntil { model.presentation == nil }

        let file = try makeFile()
        defer { try? FileManager.default.removeItem(at: file) }
        let removed = expectation(description: "Отозванная копия удалена")
        await attempt.gate.finish(lease(file: file, removed: removed))
        await fulfillment(of: [removed], timeout: 2)

        XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
        XCTAssertNil(model.presentation)
    }

    func testCloseCleansFileAndOldDismissalDoesNotCloseNewAttempt() async throws {
        let target = target()
        let first = PreviewTestAttempt()
        let second = PreviewTestAttempt()
        let attempts = PreviewTestAttempts([first, second])
        let model = WorkspaceReceivedAttachmentPreviewModel(route: target.route, source: .init(
            acquire: { _ in try await attempts.acquire() },
            waitForRevocation: { _ in
                let events = AsyncStream<Void>.makeStream()
                defer { events.continuation.finish() }
                var iterator = events.stream.makeAsyncIterator()
                _ = await iterator.next()
            }
        ))
        model.synchronize(visibleTargets: [target])
        model.setAccess(true)
        let firstFile = try makeFile()
        let secondFile = try makeFile()
        defer {
            try? FileManager.default.removeItem(at: firstFile)
            try? FileManager.default.removeItem(at: secondFile)
        }

        model.open(target)
        let firstID = try XCTUnwrap(model.presentation?.id)
        await fulfillment(of: [first.started], timeout: 2)
        await first.gate.finish(lease(file: firstFile))
        try await waitUntil { model.presentation?.phase == .ready(firstFile) }
        model.close()
        XCTAssertFalse(FileManager.default.fileExists(atPath: firstFile.path))

        model.open(target)
        XCTAssertNotEqual(model.presentation?.id, firstID)
        model.close(firstID)
        await fulfillment(of: [second.started], timeout: 2)
        await second.gate.finish(lease(file: secondFile))
        try await waitUntil { model.presentation?.phase == .ready(secondFile) }
        model.setAccess(false)
        XCTAssertNil(model.presentation)
        XCTAssertFalse(FileManager.default.fileExists(atPath: secondFile.path))
    }

    func testDroppingViewerReleasesLateLease() async throws {
        let target = target()
        let attempt = PreviewTestAttempt()
        var model: WorkspaceReceivedAttachmentPreviewModel? = .init(route: target.route, source: attempt.source)
        let viewer = { [weak model] in model }
        model?.synchronize(visibleTargets: [target])
        model?.setAccess(true)
        model?.open(target)
        await fulfillment(of: [attempt.started], timeout: 2)
        model = nil
        XCTAssertNil(viewer())

        let file = try makeFile()
        defer { try? FileManager.default.removeItem(at: file) }
        let removed = expectation(description: "Копия закрытого окна удалена")
        await attempt.gate.finish(lease(file: file, removed: removed))
        await fulfillment(of: [removed], timeout: 2)
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
    }

    func testLeaseRevocationClosesReadyPreviewAndReleasesFile() async throws {
        let target = target()
        let file = try makeFile()
        defer { try? FileManager.default.removeItem(at: file) }
        let events = AsyncStream<Void>.makeStream()
        let model = WorkspaceReceivedAttachmentPreviewModel(route: target.route, source: .init(acquire: { _ in
            .init(fileURL: file, waitForRevocation: {
                var iterator = events.stream.makeAsyncIterator()
                _ = await iterator.next()
            }, release: {
                try? FileManager.default.removeItem(at: file)
            })
        }))
        model.synchronize(visibleTargets: [target])
        model.setAccess(true)
        model.open(target)
        try await waitUntil { model.presentation?.phase == .ready(file) }

        events.continuation.finish()
        try await waitUntil { model.presentation == nil }
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
    }

    func testRemoteURLIsRejectedAndLeaseReleased() async throws {
        let target = target()
        let url = try XCTUnwrap(URL(string: "https://example.test/fixture.txt"))
        let removed = expectation(description: "Разрешение для внешней ссылки снято")
        let attempt = PreviewTestAttempt()
        let model = WorkspaceReceivedAttachmentPreviewModel(route: target.route, source: attempt.source)
        model.synchronize(visibleTargets: [target])
        model.setAccess(true)
        model.open(target)
        await fulfillment(of: [attempt.started], timeout: 2)
        await attempt.gate.finish(.init(fileURL: url, release: { removed.fulfill() }))
        await fulfillment(of: [removed], timeout: 2)
        XCTAssertEqual(model.presentation?.phase, .failed)
    }

    func testThumbnailRejectsLateLeaseAfterRevocation() async throws {
        let attempt = PreviewTestAttempt()
        let thumbnail = WorkspaceReceivedAttachmentThumbnailModel()
        thumbnail.start(target: target(), source: attempt.source)
        await fulfillment(of: [attempt.started, attempt.watching], timeout: 2)
        attempt.revoke()
        let file = try makeFile()
        let removed = expectation(description: "Отозванная копия миниатюры удалена")
        await attempt.gate.finish(lease(file: file, removed: removed))
        await fulfillment(of: [removed], timeout: 2)
        XCTAssertNil(thumbnail.image)
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
    }

    func testThumbnailAcquisitionFailureCanBeRetried() async throws {
        let thumbnail = WorkspaceReceivedAttachmentThumbnailModel()
        let failure = WorkspaceReceivedAttachmentPreviewSource(acquire: { _ in
            throw CocoaError(.fileReadNoSuchFile)
        })
        thumbnail.start(target: target(), source: failure)
        try await waitUntil { thumbnail.unavailable }
        XCTAssertNil(thumbnail.image)

        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".png")
        let data = try XCTUnwrap(UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8)).image { _ in
            UIColor.red.setFill()
            UIRectFill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }.pngData())
        try data.write(to: file)
        defer { thumbnail.stop(); try? FileManager.default.removeItem(at: file) }
        let source = WorkspaceReceivedAttachmentPreviewSource(acquire: { _ in .init(fileURL: file, release: {}) })
        thumbnail.start(target: target(), source: source)
        try await waitUntil { thumbnail.image != nil }
        XCTAssertFalse(thumbnail.unavailable)
    }

    func testThumbnailCanLoadAgainAfterDisappearing() async throws {
        let thumbnail = WorkspaceReceivedAttachmentThumbnailModel()
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".png")
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8))
        let data = try XCTUnwrap(renderer.image { _ in UIColor.red.setFill(); UIRectFill(CGRect(x: 0, y: 0, width: 8, height: 8)) }.pngData())
        try data.write(to: file)
        defer { try? FileManager.default.removeItem(at: file) }
        let source = WorkspaceReceivedAttachmentPreviewSource(acquire: { _ in
            .init(fileURL: file, release: {})
        })
        thumbnail.start(target: target(), source: source)
        try await waitUntil { thumbnail.image != nil }
        thumbnail.stop()
        XCTAssertNil(thumbnail.image)
        thumbnail.start(target: target(generation: 2), source: source)
        try await waitUntil { thumbnail.image != nil }
        thumbnail.stop()
        XCTAssertNil(thumbnail.image)
    }

    func testInlineCacheReusesDecodedImageAndDropsRevokedTargets() async throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".png")
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8))
        let data = try XCTUnwrap(renderer.image { _ in
            UIColor.red.setFill()
            UIRectFill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }.pngData())
        try data.write(to: file)
        defer { try? FileManager.default.removeItem(at: file) }
        let source = WorkspaceReceivedAttachmentPreviewSource(acquire: { _ in .init(fileURL: file, release: {}) })
        let cache = WorkspaceInlineMediaCache()
        let target = target()
        let key = WorkspaceInlineMediaKey(target: target, video: false)
        cache.synchronize([target])
        let first = try XCTUnwrap(cache.model(key, source: source))
        try await waitUntil { first.image != nil }
        XCTAssertTrue(cache.peek(key) === first)
        XCTAssertTrue(cache.model(key, source: source) === first)
        cache.synchronize([])
        XCTAssertNil(cache.peek(key))
        XCTAssertNil(first.image)
        XCTAssertNil(cache.model(key, source: source))
    }

    func testInlineCacheEnforcesDecodedBudget() async throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".png")
        let data = try XCTUnwrap(UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8)).image { _ in
            UIColor.red.setFill()
            UIRectFill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }.pngData())
        try data.write(to: file)
        defer { try? FileManager.default.removeItem(at: file) }
        let cache = WorkspaceInlineMediaCache(budget: 0)
        let target = target()
        let key = WorkspaceInlineMediaKey(target: target, video: false)
        cache.synchronize([target])
        let source = WorkspaceReceivedAttachmentPreviewSource(acquire: { _ in .init(fileURL: file, release: {}) })
        _ = cache.model(key, source: source)
        try await waitUntil { cache.peek(key) == nil }
    }

    private func target(
        account: String = "current", generation: UInt64 = 1, chat: String = "chat",
        message: String = "message", reference: String = "file"
    ) -> WorkspaceReceivedAttachmentTarget {
        .init(route: .init(scopeID: .init(owner: .init(
            accountID: account,
            organizationID: "org",
            server: "https://example.test",
            projectID: "project",
            userID: "user"
        ), generation: generation), chatID: .init(rawValue: chat)), messageID: message, referenceID: reference)
    }

    private func model(for route: WorkspaceHistoryRoute) -> WorkspaceReceivedAttachmentPreviewModel {
        .init(route: route, source: .init(acquire: { _ in throw CancellationError() }, waitForRevocation: { _ in }))
    }

    private func waitUntil(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(2))
        while !condition() {
            if ContinuousClock.now >= deadline {
                XCTFail("Состояние просмотра не изменилось до истечения ожидания")
                throw CancellationError()
            }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    private func makeFile() throws -> URL {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString)
            .appendingPathExtension("txt")
        try Data("Synthetic attachment".utf8).write(to: url)
        return url
    }

    private func lease(file: URL, removed: XCTestExpectation? = nil) -> WorkspaceReceivedAttachmentLease {
        .init(fileURL: file, release: {
            try? FileManager.default.removeItem(at: file)
            removed?.fulfill()
        })
    }
}

/// Имитирует выдачу копии, которая может завершиться уже после отмены ожидания.
private actor PreviewTestGate {
    private var result: WorkspaceReceivedAttachmentLease?
    private var waiting: CheckedContinuation<WorkspaceReceivedAttachmentLease, Never>?

    func acquire() async -> WorkspaceReceivedAttachmentLease {
        if let result {
            self.result = nil
            return result
        }
        return await withCheckedContinuation { waiting = $0 }
    }

    func finish(_ lease: WorkspaceReceivedAttachmentLease) {
        if let waiting {
            self.waiting = nil
            waiting.resume(returning: lease)
        } else {
            result = lease
        }
    }
}

private struct PreviewTestAttempt: Sendable {
    let gate = PreviewTestGate()
    let started = XCTestExpectation(description: "Источник начал выдачу локальной копии")
    let watching = XCTestExpectation(description: "Источник наблюдает отзыв")
    private let events = AsyncStream<Void>.makeStream()

    var source: WorkspaceReceivedAttachmentPreviewSource {
        .init(acquire: { _ in await acquire() }, waitForRevocation: { _ in
            var iterator = events.stream.makeAsyncIterator()
            watching.fulfill()
            _ = await iterator.next()
        })
    }

    func acquire() async -> WorkspaceReceivedAttachmentLease {
        started.fulfill()
        return await gate.acquire()
    }

    func revoke() {
        events.continuation.yield(())
        events.continuation.finish()
    }
}

private actor PreviewTestAttempts {
    var remaining: [PreviewTestAttempt]

    init(_ remaining: [PreviewTestAttempt]) {
        self.remaining = remaining
    }

    func acquire() async throws -> WorkspaceReceivedAttachmentLease {
        guard !remaining.isEmpty else { throw CancellationError() }
        return await remaining.removeFirst().acquire()
    }
}
