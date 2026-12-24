import Foundation
import Observation
import OSLog

/// Каталог, текущая папка и операции пользователя в пределах одного входа.
@MainActor
@Observable
final class WorkspaceMailModel {
    enum Status: Equatable {
        case loading, ready, unconfigured, denied, failed
    }

    enum Paging: Equatable {
        case idle, loading, failed
    }

    enum Command {
        case change(MobileMailAction, destination: String? = nil)
        case delete
    }

    private enum Page {
        case messages(WorkspaceMailPage)
        case drafts(WorkspaceDraftPage)
        case outgoing(WorkspaceOutgoingPage)

        var next: (@Sendable () async throws -> Page)? {
            switch self {
            case let .messages(page):
                guard let load = page.next else { return nil }
                return { .messages(try await load()) }
            case let .drafts(page):
                guard let load = page.next else { return nil }
                return { .drafts(try await load()) }
            case let .outgoing(page):
                guard let load = page.next else { return nil }
                return { .outgoing(try await load()) }
            }
        }
    }

    private static let log = Logger(subsystem: "com.exordos.workspace", category: "Mail")
    private let scopeID: WorkspaceSignedInScope.ID
    private let source: WorkspaceMailSource
    @ObservationIgnored private var loadOperation: UUID?
    @ObservationIgnored private var pageOperation: UUID?

    private var loadedPages = 0
    private var pendingBackgroundRefresh = false
    private var nextPage: (@Sendable () async throws -> Page)?
    private(set) var inboxAttempt = UUID()
    private(set) var pageAttempt: UUID?
    private(set) var status = Status.loading
    private(set) var paging = Paging.idle
    private(set) var catalog: MobileMailCatalog?
    private(set) var destination: WorkspaceMailDestination?
    private(set) var unreadOnly = false
    private(set) var rows: [WorkspaceMailRow] = []
    private(set) var drafts: [WorkspaceSavedDraft] = []
    private(set) var outgoing: [WorkspaceOutgoingRow] = []
    private(set) var selected = Set<String>()
    private(set) var isSelecting = false
    private(set) var busy = false
    private(set) var refreshing = false
    var search = ""
    var notice: Notice?

    enum Notice: Equatable {
        case refresh
        case write
        case partial(Int)
        case uncertain
    }

    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceMailSource) {
        self.scopeID = scopeID
        self.source = source
    }

    var hasMore: Bool { nextPage != nil }

    var folder: MobileMailFolder? {
        guard case let .folder(id) = destination else { return nil }
        return catalog?.folders.first { $0.id == id }
    }

    var mailboxID: String? {
        switch destination {
        case .folder: folder?.mailbox
        case let .starred(id), let .drafts(id), let .outbox(id): id
        case nil: nil
        }
    }

    var visibleRows: [WorkspaceMailRow] {
        let term = search.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !term.isEmpty else { return rows }
        return rows.filter { row in
            [row.from, row.subject, row.preview].compactMap { $0 }.contains {
                $0.localizedStandardContains(term)
            }
        }
    }

    var selectedRows: [WorkspaceMailRow] { rows.filter { selected.contains($0.id) } }

    /// Прерывает старую ленту сразу, чтобы строки другой папки не были доступны.
    func open(_ destination: WorkspaceMailDestination) {
        guard !busy, destination != self.destination else { return }
        self.destination = destination
        search = ""
        unreadOnly = false
        finishSelection()
        reloadList()
    }

    func setUnreadOnly(_ unreadOnly: Bool) {
        guard !busy, self.unreadOnly != unreadOnly else { return }
        self.unreadOnly = unreadOnly
        finishSelection()
        reloadList()
    }

    func toggleSelection(_ row: WorkspaceMailRow) {
        guard !busy, row.change != nil else { return }
        isSelecting = true
        if !selected.insert(row.id).inserted {
            selected.remove(row.id)
        }
    }

    func selectVisibleRows() {
        let ids = Set(visibleRows.filter { $0.change != nil }.map(\.id))
        if ids.isSubset(of: selected) { selected.subtract(ids) }
        else { selected.formUnion(ids) }
    }

    func finishSelection() {
        selected.removeAll()
        isSelecting = false
    }

    func retryInbox() {
        guard status == .failed else { return }
        reloadList()
    }

    private func reloadList() {
        resetPage()
        status = .loading
        inboxAttempt = UUID()
    }

    func requestNextPage() {
        guard status == .ready, hasMore, paging != .loading, !busy, !refreshing else { return }
        paging = .loading
        pageAttempt = UUID()
    }

    /// Загружает каталог при входе и переключает ленту на выбранную папку.
    func loadInbox(attempt: UUID) async {
        guard !Task.isCancelled, attempt == inboxAttempt, status == .loading else { return }
        await load(attempt: attempt, refreshCatalog: catalog == nil, background: false)
        await applyPendingRefresh()
    }

    /// Обновляет текущую папку, не убирая открытую ленту во время запроса.
    func refresh(background: Bool = false) async {
        guard !busy, !refreshing, status != .loading, status != .denied else { return }
        if background, isSelecting || paging == .loading { return }
        await load(attempt: inboxAttempt, refreshCatalog: true, background: background)
        await applyPendingRefresh()
    }

    /// Событие, пришедшее во время выбора или перелистывания, сохраняется до освобождения экрана.
    func serverChanged() async {
        pendingBackgroundRefresh = true
        await applyPendingRefresh()
    }

    func applyPendingRefresh() async {
        guard pendingBackgroundRefresh, !isSelecting, paging != .loading, !busy, !refreshing,
              status != .loading, status != .denied else { return }
        pendingBackgroundRefresh = false
        await load(attempt: inboxAttempt, refreshCatalog: true, background: true)
    }

    private func load(attempt: UUID, refreshCatalog: Bool, background: Bool) async {
        guard scopeID == source.scopeID else {
            revokeAccess()
            return
        }
        let operation = UUID()
        loadOperation = operation
        refreshing = true
        Self.log.debug("Mail list started op_id=\(operation, privacy: .public)")
        defer {
            if loadOperation == operation { refreshing = false }
            Self.log.debug("Mail list finished op_id=\(operation, privacy: .public)")
        }
        do {
            if refreshCatalog {
                let latest = try await source.catalog()
                guard accepts(attempt, operation) else { return }
                catalog = latest
                if let destination, !contains(destination, in: latest) {
                    self.destination = nil
                    unreadOnly = false
                    search = ""
                    finishSelection()
                    resetPage()
                }
                if destination == nil {
                    destination = latest.initialFolder.map { .folder($0) }
                }
            }

            guard let destination else {
                status = .unconfigured
                return
            }
            let previousPages = max(1, loadedPages)
            var pages = [try await loadPage(destination)]
            while pages.count < previousPages, let next = pages.last?.next, accepts(attempt, operation) {
                pages.append(try await next())
            }
            guard accepts(attempt, operation) else { return }
            if background, paging == .loading || isSelecting {
                pendingBackgroundRefresh = true
                return
            }
            resetPage()
            pages.forEach(append)
            selected.formIntersection(rows.map(\.id))
            status = .ready
        } catch {
            guard accepts(attempt, operation) else { return }
            if losesAccess(error) {
                revokeAccess()
            } else if status == .loading || status == .failed {
                status = .failed
            } else if !background {
                notice = .refresh
            }
        }
    }

    func loadNextPage(attempt: UUID) async {
        guard !Task.isCancelled, attempt == pageAttempt, paging == .loading, let nextPage else { return }
        let operation = UUID()
        pageOperation = operation
        do {
            let page = try await nextPage()
            guard acceptsPage(attempt, operation) else { return }
            append(page)
            paging = .idle
        } catch {
            guard acceptsPage(attempt, operation) else { return }
            if losesAccess(error) {
                revokeAccess()
            } else {
                paging = .failed
            }
        }
        pageAttempt = nil
        await applyPendingRefresh()
    }

    /// Отправляет подтверждённые ссылки по одной и оставляет неприменённые строки выделенными.
    @discardableResult
    func execute(_ command: Command, rows: [WorkspaceMailRow]) async -> Bool {
        guard !busy, !rows.isEmpty else { return false }
        busy = true
        let result = await apply(command, rows: rows)
        busy = false
        return await finish(result)
    }

    /// Считывает всю корзину перед удалением, чтобы курсор не менялся от собственных записей.
    func clearTrash(_ folder: MobileMailFolder) async {
        guard !busy, folder.kind == .trash, status != .denied else { return }
        busy = true
        do {
            var page = try await source.page(.folder(folder.id), .all)
            var seen = Set<String>()
            var all: [WorkspaceMailRow] = []
            while !Task.isCancelled {
                let added = page.rows.filter { seen.insert($0.id).inserted }
                all += added
                guard let next = page.next else { break }
                guard !added.isEmpty else { throw WorkspaceMailSourceError.unavailable }
                page = try await next()
            }
            let result = await apply(.delete, rows: all)
            busy = false
            _ = await finish(result)
        } catch {
            busy = false
            if !Task.isCancelled {
                if losesAccess(error) { revokeAccess() }
                else { notice = .write }
            }
        }
    }

    func createFolder(mailbox: String, name: String) async -> Bool {
        guard let createFolder = source.createFolder else { return false }
        return await write { try await createFolder(mailbox, name) }
    }

    func connect(_ connection: MobileMailboxConnection) async -> Bool {
        guard let connect = source.connect else { return false }
        return await write { try await connect(connection) }
    }

    private func write(_ run: () async throws -> Void) async -> Bool {
        guard !busy, status != .denied else { return false }
        busy = true
        do {
            try await run()
            busy = false
            await refresh()
            return !Task.isCancelled && status != .denied
        } catch {
            busy = false
            if !Task.isCancelled {
                if losesAccess(error) { revokeAccess() }
                else if error as? WorkspaceMailSourceError == .uncertain {
                    await refresh()
                    notice = .uncertain
                } else { notice = .write }
            }
            return false
        }
    }

    private struct Result {
        var successes = Set<String>()
        var failures = 0
        var uncertain = false
        var denied = false
    }

    private func apply(_ command: Command, rows: [WorkspaceMailRow]) async -> Result {
        var result = Result()
        for row in rows {
            guard !Task.isCancelled else { break }
            do {
                switch command {
                case let .change(action, destination):
                    guard let change = row.change else { throw WorkspaceMailSourceError.unavailable }
                    try await change(action, destination)
                case .delete:
                    guard let delete = row.delete else { throw WorkspaceMailSourceError.unavailable }
                    try await delete()
                }
                result.successes.insert(row.id)
            } catch {
                if losesAccess(error) {
                    result.denied = true
                    break
                }
                result.failures += 1
                result.uncertain = result.uncertain || error as? WorkspaceMailSourceError == .uncertain
            }
        }
        return result
    }

    private func finish(_ result: Result) async -> Bool {
        guard !Task.isCancelled else { return false }
        if result.denied {
            revokeAccess()
            return false
        }
        selected.subtract(result.successes)
        if selected.isEmpty { finishSelection() }
        await refreshAfterWrite()
        if result.uncertain {
            notice = .uncertain
        } else if result.failures > 0 {
            notice = result.successes.isEmpty && result.failures == 1 ? .write : .partial(result.failures)
        }
        return result.failures == 0
    }

    private func refreshAfterWrite() async {
        guard status != .denied else { return }
        await load(attempt: inboxAttempt, refreshCatalog: true, background: false)
        await applyPendingRefresh()
    }

    private func loadPage(_ destination: WorkspaceMailDestination) async throws -> Page {
        switch destination {
        case .folder, .starred:
            let filter: MobileMailFilter = unreadOnly ? .unread : .all
            return .messages(try await source.page(destination, filter))
        case let .drafts(id):
            guard let compose = source.compose else { throw WorkspaceMailSourceError.unavailable }
            return .drafts(try await compose.drafts(id))
        case let .outbox(id):
            guard let compose = source.compose else { throw WorkspaceMailSourceError.unavailable }
            return .outgoing(try await compose.outgoing(id))
        }
    }

    private func contains(_ destination: WorkspaceMailDestination, in catalog: MobileMailCatalog) -> Bool {
        switch destination {
        case let .folder(id): catalog.folders.contains { $0.id == id }
        case let .starred(id), let .drafts(id), let .outbox(id): catalog.mailboxes.contains { $0.id == id }
        }
    }

    private func append(_ page: Page) {
        switch page {
        case let .messages(value):
            var seen = Set(rows.map(\.id))
            rows += value.rows.filter { seen.insert($0.id).inserted }
        case let .drafts(value):
            var seen = Set(drafts.map(\.id))
            drafts += value.rows.filter { seen.insert($0.id).inserted }
        case let .outgoing(value):
            var seen = Set(outgoing.map(\.id))
            outgoing += value.rows.filter { seen.insert($0.id).inserted }
        }
        nextPage = page.next
        loadedPages += 1
    }

    private func resetPage() {
        rows.removeAll()
        drafts.removeAll()
        outgoing.removeAll()
        paging = .idle
        nextPage = nil
        loadedPages = 0
        pageAttempt = nil
    }

    private func accepts(_ attempt: UUID, _ operation: UUID) -> Bool {
        !Task.isCancelled && inboxAttempt == attempt && loadOperation == operation
    }

    private func acceptsPage(_ attempt: UUID, _ operation: UUID) -> Bool {
        !Task.isCancelled && pageAttempt == attempt && pageOperation == operation
    }

    private func revokeAccess() {
        resetPage()
        finishSelection()
        catalog = nil
        destination = nil
        status = .denied
    }

    private func losesAccess(_ error: any Error) -> Bool {
        let reason = error as? WorkspaceMailSourceError
        if let native = error as? MobileMailError {
            switch native {
            case .Denied, .StaleSession: return true
            default: break
            }
        }
        return reason == .denied || reason == .staleSession
    }
}
