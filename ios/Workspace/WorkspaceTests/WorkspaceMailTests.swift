import XCTest
@testable import Workspace

@MainActor
final class WorkspaceMailTests: XCTestCase {
    /// Проверяет адреса до запроса внешних изображений.
    func testRemoteImageURLs() {
        XCTAssertNotNil(WorkspaceMailRemoteImages.allowedURL("https://images.example.com/picture.png"))
        for url in ["http://images.example.com/a", "https://localhost/a",
                    "https://127.0.0.1/a", "https://user@images.example.com/a",
                    "https://images.local/a", "https://images.example.com:8443/a"] {
            XCTAssertNil(WorkspaceMailRemoteImages.allowedURL(url))
        }
        XCTAssertNil(WorkspaceMailRemoteImages.rasterPNG(Data("not an image".utf8)))
    }

    /// Внешние ссылки не вытесняют встроенные картинки из лимита.
    func testImageLimitsApplyAfterFiltering() {
        let remote = (0..<20).map {
            WorkspaceMailImageReference(index: UInt32($0), remoteURL: "https://images.example.com/a", inlinePng: nil)
        }
        let inline = WorkspaceMailImageReference(index: 20, remoteURL: nil, inlinePng: { nil })
        let references = remote + [inline]
        XCTAssertEqual(WorkspaceMailRemoteImages.inlineReferences(references).map(\.index), [20])
        XCTAssertEqual(WorkspaceMailRemoteImages.remoteReferences(references).count, 20)
    }

    /// Согласие и поздний ответ не переходят к следующему письму.
    func testImageConsentResetsForNextMessage() {
        var consent = WorkspaceMailImageConsent()
        XCTAssertFalse(consent.allowed)
        XCTAssertNil(consent.remoteURL("https://images.example.com/a"))
        consent.allow()
        XCTAssertNotNil(consent.remoteURL("https://images.example.com/a"))
        let first = consent.request
        XCTAssertTrue(consent.allowed)
        consent.reset()
        XCTAssertFalse(consent.allowed)
        XCTAssertNil(consent.remoteURL("https://images.example.com/a"))
        XCTAssertFalse(consent.accepts(first))
        consent.allow()
        XCTAssertFalse(consent.accepts(first))
        XCTAssertTrue(consent.accepts(consent.request))
    }

    /// Настроенный пустой ящик отличается от отсутствия настройки и отказа в доступе.
    func testInboxAvailabilityStates() async {
        let scope = makeScope()
        let scenarios: [(WorkspaceMailModel.Status, @Sendable () async throws -> MobileMailCatalog)] = [
            (.ready, { Self.catalog() }),
            (.unconfigured, { MobileMailCatalog(mailboxes: [], folders: [], initialFolder: nil) }),
            (.denied, { throw WorkspaceMailSourceError.denied }),
        ]

        for (status, load) in scenarios {
            let model = WorkspaceMailModel(scopeID: scope, source: .init(scopeID: scope, catalog: load,
                page: { _, _ in .init(rows: [], next: nil) }))
            await model.loadInbox(attempt: model.inboxAttempt)
            XCTAssertEqual(model.status, status)
            XCTAssertTrue(model.rows.isEmpty)
            XCTAssertFalse(model.hasMore)
        }
    }

    /// Повтор начального запроса открывает список, затем строка читает своё письмо.
    func testRetryInboxAndOpenMessage() async throws {
        let scope = makeScope()
        let row = makeRow(id: "review", body: "Plain text for the review")
        let scripted = ScriptedMailInbox([
            .failure(.unavailable),
            .success(.init(rows: [row], next: nil)),
        ])
        let model = WorkspaceMailModel(
            scopeID: scope,
            source: makeSource(scope, page: { _, _ in try await scripted.load() })
        )

        let first = model.inboxAttempt
        await model.loadInbox(attempt: first)
        XCTAssertEqual(model.status, .failed)
        model.retryInbox()
        XCTAssertNotEqual(model.inboxAttempt, first)
        await model.loadInbox(attempt: model.inboxAttempt)

        XCTAssertEqual(model.status, .ready)
        let selected = try XCTUnwrap(model.rows.first)
        let detail = try await selected.loadDetail()
        XCTAssertEqual(detail.body, "Plain text for the review")
    }

    /// Сбой продолжения оставляет первую страницу, а повтор не дублирует строки.
    func testPageRetryRetainsRowsAndDeduplicatesOverlaps() async throws {
        let scope = makeScope()
        let first = makeRow(id: "first")
        let second = makeRow(id: "second")
        let replies = ScriptedMailPage([
            .failure(.unavailable),
            .success(.init(rows: [first, second], next: nil)),
        ])
        let source = makeSource(scope) { _, _ in
            .init(rows: [first], next: { try await replies.load() })
        }
        let model = WorkspaceMailModel(scopeID: scope, source: source)
        await model.loadInbox(attempt: model.inboxAttempt)

        model.requestNextPage()
        let failed = try XCTUnwrap(model.pageAttempt)
        await model.loadNextPage(attempt: failed)
        XCTAssertEqual(model.paging, .failed)
        XCTAssertEqual(model.rows.map(\.id), ["first"])
        XCTAssertTrue(model.hasMore)

        model.requestNextPage()
        let retry = try XCTUnwrap(model.pageAttempt)
        await model.loadNextPage(attempt: retry)
        XCTAssertEqual(model.paging, .idle)
        XCTAssertEqual(model.rows.map(\.id), ["first", "second"])
        XCTAssertFalse(model.hasMore)
    }

    /// Быстрый ответ после повторного входа на экран заменяет отменённый ответ.
    func testCancelledInboxDoesNotPublishLateRows() async {
        let scope = makeScope()
        let delayed = DelayedMailInbox(started: expectation(description: "Старый запрос ждёт ответа"))
        let model = WorkspaceMailModel(
            scopeID: scope,
            source: makeSource(scope, page: { _, _ in await delayed.load() })
        )
        let attempt = model.inboxAttempt
        let first = Task { await model.loadInbox(attempt: attempt) }
        await fulfillment(of: [delayed.started], timeout: 2)
        first.cancel()

        await model.loadInbox(attempt: attempt)
        await delayed.finish(.init(rows: [makeRow(id: "old")], next: nil))
        await first.value

        XCTAssertEqual(model.status, .ready)
        XCTAssertTrue(model.rows.isEmpty)
    }

    /// Новое поколение никогда не читает данные источника старого поколения.
    func testScopeMismatchDoesNotCallSource() async {
        let old = makeScope(generation: 1)
        let new = makeScope(generation: 2)
        let unexpected = expectation(description: "Старый сеанс получил запрос")
        unexpected.isInverted = true
        let source = WorkspaceMailSource(scopeID: old, catalog: {
            unexpected.fulfill()
            return Self.catalog()
        }, page: { _, _ in .init(rows: [], next: nil) })
        let model = WorkspaceMailModel(scopeID: new, source: source)

        await model.loadInbox(attempt: model.inboxAttempt)

        XCTAssertEqual(model.status, .denied)
        XCTAssertTrue(model.rows.isEmpty)
        await fulfillment(of: [unexpected], timeout: 0.1)
    }

    /// Отзыв доступа во время подгрузки закрывает и старые строки.
    func testRevokedAccessClearsInboxOnPageRequest() async throws {
        let scope = makeScope()
        let row = makeRow(id: "private")
        let source = makeSource(scope) { _, _ in
            .init(rows: [row], next: { throw WorkspaceMailSourceError.staleSession })
        }
        let model = WorkspaceMailModel(scopeID: scope, source: source)

        await model.loadInbox(attempt: model.inboxAttempt)
        XCTAssertEqual(model.rows.map(\.id), ["private"])
        model.requestNextPage()
        let attempt = try XCTUnwrap(model.pageAttempt)
        await model.loadNextPage(attempt: attempt)

        XCTAssertEqual(model.status, .denied)
        XCTAssertTrue(model.rows.isEmpty)
        XCTAssertFalse(model.hasMore)
    }

    /// Переключение папки отменяет применение списка старой папки и сбрасывает поиск.
    func testSwitchFolderDiscardsLateRows() async {
        let scope = makeScope()
        let delayed = DelayedMailInbox(started: expectation(description: "Старая папка ещё загружается"))
        let model = WorkspaceMailModel(scopeID: scope, source: makeSource(scope) { destination, _ in
            if destination == .folder("inbox") { return await delayed.load() }
            return .init(rows: [], next: nil)
        })
        let first = Task { await model.loadInbox(attempt: model.inboxAttempt) }
        await fulfillment(of: [delayed.started], timeout: 2)
        model.search = "old"
        model.open(.folder("archive"))
        await model.loadInbox(attempt: model.inboxAttempt)
        await delayed.finish(.init(rows: [makeRow(id: "old")], next: nil))
        await first.value
        XCTAssertEqual(model.folder?.id, "archive")
        XCTAssertTrue(model.rows.isEmpty)
        XCTAssertTrue(model.search.isEmpty)
    }

    /// Повтор групповой команды касается только строк с ошибкой.
    func testPartialBatchKeepsFailedSelection() async {
        let scope = makeScope()
        var success = makeRow(id: "success")
        success.change = { _, _ in }
        var failed = makeRow(id: "failed")
        failed.change = { _, _ in throw WorkspaceMailSourceError.unavailable }
        let rows = [success, failed]
        let model = WorkspaceMailModel(scopeID: scope, source: makeSource(scope) { _, _ in
            .init(rows: rows, next: nil)
        })
        await model.loadInbox(attempt: model.inboxAttempt)
        model.toggleSelection(success)
        model.toggleSelection(failed)
        let changed = await model.execute(.change(.read), rows: model.selectedRows)
        XCTAssertFalse(changed)
        XCTAssertEqual(model.notice, .partial(1))
        XCTAssertEqual(model.selected, ["failed"])
    }

    /// Событие во время выбора откладывается и сохраняет число загруженных страниц.
    func testBackgroundRefreshRetainsLoadedPagesAfterSelection() async throws {
        let scope = makeScope()
        var first = makeRow(id: "first")
        first.change = { _, _ in }
        let second = makeRow(id: "second")
        let updated = makeRow(id: "updated")
        let initialRow = first
        let scripted = ScriptedMailInbox([
            .success(.init(rows: [initialRow], next: { .init(rows: [second], next: nil) })),
            .success(.init(rows: [initialRow], next: { .init(rows: [updated], next: nil) }))
        ])
        let model = WorkspaceMailModel(scopeID: scope, source: makeSource(scope) { _, _ in
            try await scripted.load()
        })
        await model.loadInbox(attempt: model.inboxAttempt)
        model.requestNextPage()
        let attempt = try XCTUnwrap(model.pageAttempt)
        await model.loadNextPage(attempt: attempt)
        model.toggleSelection(first)
        await model.serverChanged()
        XCTAssertEqual(model.rows.map(\.id), ["first", "second"])
        model.finishSelection()
        await model.applyPendingRefresh()
        XCTAssertEqual(model.rows.map(\.id), ["first", "updated"])
    }

    private func makeSource(
        _ scope: WorkspaceSignedInScope.ID,
        page: @escaping @Sendable (WorkspaceMailDestination, MobileMailFilter) async throws -> WorkspaceMailPage
    ) -> WorkspaceMailSource {
        .init(scopeID: scope, catalog: { Self.catalog() }, page: page)
    }

    nonisolated private static func catalog() -> MobileMailCatalog {
        MobileMailCatalog(mailboxes: [], folders: [
            MobileMailFolder(id: "inbox", mailbox: nil, name: "Inbox", kind: .inbox, unreadCount: 0),
            MobileMailFolder(id: "archive", mailbox: nil, name: "Archive", kind: .archive, unreadCount: 0)
        ], initialFolder: "inbox")
    }

    private func makeScope(generation: UInt64 = 1) -> WorkspaceSignedInScope.ID {
        WorkspaceSignedInScope(context: OwnerContext(
            accountId: "test-mail-account",
            organizationId: "test-mail-organization",
            server: "https://workspace.example.invalid",
            projectId: "test-mail-project",
            userId: "test-mail-user"
        ), generation: generation, projectName: nil).id
    }

    private func makeRow(id: String, body: String? = nil) -> WorkspaceMailRow {
        let from = "sender@example.invalid"
        return WorkspaceMailRow(
            id: id, from: from, subject: id, preview: body, date: nil, isRead: false,
            loadDetail: { .init(from: from, subject: id, date: nil, to: [], cc: [], body: body) }
        )
    }
}

private actor ScriptedMailInbox {
    private var replies: [Result<WorkspaceMailPage, WorkspaceMailSourceError>]

    init(_ replies: [Result<WorkspaceMailPage, WorkspaceMailSourceError>]) {
        self.replies = replies
    }

    func load() throws -> WorkspaceMailPage {
        try replies.removeFirst().get()
    }
}

private actor ScriptedMailPage {
    private var replies: [Result<WorkspaceMailPage, WorkspaceMailSourceError>]

    init(_ replies: [Result<WorkspaceMailPage, WorkspaceMailSourceError>]) {
        self.replies = replies
    }

    func load() throws -> WorkspaceMailPage {
        try replies.removeFirst().get()
    }
}

/// Имитирует ядро, которое может отдать старый ответ после отмены ожидания.
private actor DelayedMailInbox {
    nonisolated let started: XCTestExpectation
    private var pending: CheckedContinuation<WorkspaceMailPage, Never>?
    private var didDelay = false

    init(started: XCTestExpectation) {
        self.started = started
    }

    func load() async -> WorkspaceMailPage {
        if didDelay { return .init(rows: [], next: nil) }
        didDelay = true
        return await withCheckedContinuation { pending in
            self.pending = pending
            started.fulfill()
        }
    }

    func finish(_ inbox: WorkspaceMailPage) {
        pending?.resume(returning: inbox)
        pending = nil
    }
}
