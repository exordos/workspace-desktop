import Foundation
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceTextComposerTests: XCTestCase {
    func testUnicodeSelectionAndMentionBoundaries() throws {
        let text = "😀 @Анна"
        let end = (text as NSString).length
        let query = try XCTUnwrap(WorkspaceComposerTextRanges.mention(text, selection: NSRange(location: end, length: 0)))
        XCTAssertEqual(query.text, "Анна")
        XCTAssertEqual(query.range, NSRange(location: 3, length: 5))
        XCTAssertNil(WorkspaceComposerTextRanges.mention("mail@example", selection: NSRange(location: 12, length: 0)))
        XCTAssertNil(WorkspaceComposerTextRanges.mention(text, selection: NSRange(location: end, length: 1)))
        let result = try XCTUnwrap(WorkspaceComposerTextRanges.formatted(text, selection: NSRange(location: 0, length: 2), marker: "**"))
        XCTAssertEqual(result.text, "**😀** @Анна")
        XCTAssertEqual(result.selection, NSRange(location: 2, length: 2))
        XCTAssertNil(WorkspaceComposerTextRanges.formatted(text, selection: NSRange(location: end, length: 1), marker: "**"))
    }

    func testMentionCatalogUnavailableBeforeHistoryIsReady() async {
        let history = WorkspaceHistoryModel(route: route(), source: .init(subscribe: {
            throw WorkspaceTextComposerFailure.unavailable
        }))
        do {
            _ = try await history.mentionPeople()
            XCTFail("Каталог не должен открываться до готовности истории")
        } catch {
            XCTAssertEqual(error as? WorkspaceTextComposerFailure, .unavailable)
        }
    }

    func testBlankDraftAndUnreadyComposerCannotSubmit() async {
        let model = WorkspaceTextComposerModel(route: route())
        model.edit("First message")
        await model.submit { _ in
            XCTFail("Checking composer submitted")
            return UUID().uuidString
        }
        model.updateAvailability(.unavailable)
        await model.submit { _ in
            XCTFail("Unavailable composer submitted")
            return UUID().uuidString
        }
        model.updateAvailability(.ready)
        model.edit(" \n\t ")
        await model.submit { _ in
            XCTFail("Whitespace-only message submitted")
            return UUID().uuidString
        }
        XCTAssertFalse(model.canSubmit)
    }

    func testProtectedInputNeverUsesPersistentDraftAndClearsOnLock() async {
        let model = WorkspaceTextComposerModel(route: route())
        model.bindDraftSource(.init(
            load: { _ in XCTFail("Protected draft was loaded") },
            save: { _, _, _ in XCTFail("Protected draft was saved") },
            send: { _, _, _ in
                XCTFail("Protected draft used ordinary send")
                return ""
            }
        ))
        model.updateAvailability(.encryptedReady)
        model.edit("Protected text")
        XCTAssertTrue(model.canSubmit)
        await model.submit { text in
            XCTAssertEqual(text, "Protected text")
            return UUID().uuidString
        }
        XCTAssertEqual(model.draft, "")
        model.edit("Another protected text")
        model.updateAvailability(.encryptedLocked)
        XCTAssertEqual(model.draft, "")
        XCTAssertFalse(model.canSubmit)
    }

    func testSubmissionPreservesNewerRevisionEvenWhenTextMatches() async {
        let model = readyComposer()
        let input = "  First line\nSecond line"
        model.edit(input)

        let operation = PendingSubmission()
        let task = Task { await model.submit(sendText: operation.send) }
        let queued = await operation.request()
        XCTAssertEqual(queued, input)
        XCTAssertTrue(model.isSubmitting)
        await model.submit { _ in
            XCTFail("Second submission started before the first finished")
            return UUID().uuidString
        }

        model.edit("Newer draft")
        model.edit(input)
        operation.accept()
        await task.value

        XCTAssertEqual(model.draft, input)
        XCTAssertFalse(model.isSubmitting)
        XCTAssertTrue(model.canSubmit)
    }

    func testQueueFailureKeepsDraftAndRetryClearsAcceptedRevision() async {
        let model = readyComposer()
        model.edit("First message")

        await model.submit { _ in throw WorkspaceTextComposerFailure.queueWriteFailed }
        XCTAssertEqual(model.failure, .queueWriteFailed)
        XCTAssertEqual(model.draft, "First message")
        XCTAssertTrue(model.canSubmit)

        await model.submit {
            XCTAssertEqual($0, "First message")
            return UUID().uuidString
        }
        XCTAssertNil(model.failure)
        XCTAssertEqual(model.draft, "")
        XCTAssertFalse(model.canSubmit)
    }

    func testInvalidMessageRequiresAnEditBeforeRetry() async {
        let model = readyComposer()
        model.edit("First message")
        await model.submit { _ in throw WorkspaceTextComposerFailure.invalidMessage }

        XCTAssertEqual(model.failure, .invalidMessage)
        XCTAssertFalse(model.canSubmit)
        model.edit("Edited message")
        XCTAssertNil(model.failure)
        XCTAssertTrue(model.canSubmit)
    }

    func testAccessLossInvalidatesPendingFailureWithoutAffectingAnotherRoute() async {
        let old = readyComposer()
        old.edit("Old session draft")

        let replacement = WorkspaceTextComposerModel(route: route(generation: 2))
        replacement.updateAvailability(.ready)
        replacement.edit("New session draft")
        XCTAssertNotEqual(old.route, replacement.route)

        let operation = PendingSubmission()
        let task = Task { await old.submit(sendText: operation.send) }
        let queued = await operation.request()
        XCTAssertEqual(queued, "Old session draft")
        old.invalidate()
        operation.reject()
        await task.value

        old.updateAvailability(.ready)
        old.edit("Stale text binding")
        XCTAssertEqual(old.availability, .unavailable)
        XCTAssertEqual(old.draft, "")
        XCTAssertFalse(old.isSubmitting)
        XCTAssertNil(old.failure)
        XCTAssertEqual(replacement.draft, "New session draft")
        XCTAssertTrue(replacement.canSubmit)
    }

    func testRemovingQuotePreservesAdjacentAnswersAndLastText() {
        let model = readyComposer()
        model.addQuote("first", fragment: "part")
        model.edit("First answer")
        model.addQuote("second")
        model.edit("Second answer")
        let first = model.quoteTabs[0].id
        let second = model.quoteTabs[1].id
        model.selectQuote(first)
        XCTAssertEqual(model.draft, "First answer")
        model.removeQuote(first)
        XCTAssertEqual(model.activeQuote, second)
        XCTAssertEqual(model.draft, "Second answer")
        model.removeQuote(second)
        XCTAssertNil(model.replySource)
        XCTAssertTrue(model.quoteTabs.isEmpty)
        XCTAssertEqual(model.draft, "Second answer")
    }

    func testSubmitUsesAllQuoteAnswersWithoutStaleActiveText() {
        let model = readyComposer()
        model.addQuote("first")
        model.edit("First answer")
        model.addQuote("second")
        XCTAssertTrue(model.canSubmit)
        model.selectQuote(model.quoteTabs[0].id)
        model.edit("")
        XCTAssertFalse(model.canSubmit)
        model.selectQuote(model.quoteTabs[1].id)
        XCTAssertFalse(model.canSubmit)
    }

    func testSelectingActiveQuotePreservesCurrentText() {
        let model = readyComposer()
        model.addQuote("first", fragment: "part")
        model.edit("Current answer")
        model.selectQuote(model.quoteTabs[0].id)
        XCTAssertEqual(model.draft, "Current answer")
        model.addQuote("second")
        model.selectQuote(model.quoteTabs[0].id)
        XCTAssertEqual(model.draft, "Current answer")
    }

    func testRepeatingWholeReplyKeepsLegacyDraftUntilDistinctQuote() {
        let model = readyComposer()
        model.selectReply("first")
        model.edit("Current answer")
        model.addQuote("first")
        XCTAssertEqual(model.replySource, "first")
        XCTAssertEqual(model.draft, "Current answer")
        XCTAssertTrue(model.quoteTabs.isEmpty)
        XCTAssertNil(model.activeQuote)

        model.addQuote("first", fragment: "part")
        XCTAssertEqual(model.quoteTabs.count, 2)
        XCTAssertNil(model.quoteTabs[0].fragment)
        XCTAssertEqual(model.quoteTabs[0].answer, "Current answer")
        XCTAssertEqual(model.quoteTabs[1].fragment, "part")
    }

    func testRepeatedWholeReplySubmitsThroughLegacyDraftAndClears() async {
        let model = WorkspaceTextComposerModel(route: route())
        let calls = QuoteSubmissionRecorder()
        model.bindDraftSource(.init(
            load: { completion in MainActor.assumeIsolated { completion(.success(nil)) } },
            save: { _, _, completion in
                MainActor.assumeIsolated { completion(.success(.init(id: "draft", version: 1))) }
            },
            send: { text, version, source in
                await calls.record(text: text, source: source, version: version?.version)
                return "queued"
            },
            saveQuotes: { _, completion in
                MainActor.assumeIsolated { completion(.failure(WorkspaceTextComposerFailure.queueWriteFailed)) }
            },
            sendQuotes: { _ in
                await calls.recordQuoteSend()
                throw WorkspaceTextComposerFailure.queueWriteFailed
            }
        ))
        model.updateAvailability(.ready)
        model.selectReply("original")
        model.edit("Exact answer")
        model.addQuote("original")
        await model.submit(sendText: { _ in
            XCTFail("Ожидалась отправка черновика")
            return ""
        })
        let result = await calls.result()
        XCTAssertEqual(result.text, "Exact answer")
        XCTAssertEqual(result.source, "original")
        XCTAssertEqual(result.version, 1)
        XCTAssertFalse(result.usedQuotes)
        XCTAssertEqual(result.count, 1)
        XCTAssertEqual(model.draft, "")
        XCTAssertNil(model.replySource)
    }

    private func readyComposer() -> WorkspaceTextComposerModel {
        let model = WorkspaceTextComposerModel(route: route())
        model.updateAvailability(.ready)
        return model
    }

    private func route(generation: UInt64 = 1) -> WorkspaceHistoryRoute {
        .init(
            scopeID: .init(owner: .init(
                accountID: "account",
                organizationID: "organization",
                server: "https://example.test",
                projectID: "project",
                userID: "user"
            ), generation: generation),
            chatID: .init(rawValue: "chat")
        )
    }
}

@MainActor
private final class PendingSubmission {
    private let requests = AsyncStream<String>.makeStream()
    private var completion: CheckedContinuation<String, any Error>?

    func request() async -> String? {
        var iterator = requests.stream.makeAsyncIterator()
        return await iterator.next()
    }

    func send(_ text: String) async throws -> String {
        try await withCheckedThrowingContinuation { continuation in
            completion = continuation
            requests.continuation.yield(text)
        }
    }

    func accept() {
        completion?.resume(returning: UUID().uuidString)
        completion = nil
    }

    func reject() {
        completion?.resume(throwing: WorkspaceTextComposerFailure.queueWriteFailed)
        completion = nil
    }
}


/// Запоминает вызовы отправки для проверки выбранного пути.
private actor QuoteSubmissionRecorder {
    private var text: String?
    private var source: String?
    private var version: UInt64?
    private var usedQuotes = false
    private var count = 0

    /// Записывает отправку обычного ответа.
    func record(text: String, source: String?, version: UInt64?) {
        self.text = text
        self.source = source
        self.version = version
        count += 1
    }

    /// Отмечает отправку через новый путь цитат.
    func recordQuoteSend() {
        usedQuotes = true
        count += 1
    }

    /// Возвращает записанные вызовы.
    func result() -> (text: String?, source: String?, version: UInt64?, usedQuotes: Bool, count: Int) {
        (text, source, version, usedQuotes, count)
    }
}
