import Foundation
import Observation
import OSLog

/// Состояние экрана и следующей страницы в одном поколении сеанса.
@MainActor
@Observable
final class WorkspaceMailModel {
    enum Status: Equatable {
        case loading
        case ready
        case unconfigured
        case denied
        case failed
    }

    enum Paging: Equatable {
        case idle
        case loading
        case failed
    }

    private static let log = Logger(subsystem: "com.exordos.workspace", category: "Mail")
    private let scopeID: WorkspaceSignedInScope.ID
    private let source: WorkspaceMailSource

    @ObservationIgnored private var inboxOperation: UUID?
    @ObservationIgnored private var pageOperation: UUID?

    private var nextPage: (@Sendable () async throws -> WorkspaceMailPage)?
    private(set) var inboxAttempt = UUID()
    private(set) var pageAttempt: UUID?
    private(set) var status = Status.loading
    private(set) var paging = Paging.idle
    private(set) var rows: [WorkspaceMailRow] = []

    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceMailSource) {
        self.scopeID = scopeID
        self.source = source
    }

    var hasMore: Bool { nextPage != nil }

    /// Повторяет начальный запрос, сохраняя исходный сеанс.
    func retryInbox() {
        guard status == .failed else { return }
        status = .loading
        inboxAttempt = UUID()
    }

    /// Страница меняется только по явной команде пользователя.
    func requestNextPage() {
        guard status == .ready, hasMore, paging != .loading else { return }
        paging = .loading
        pageAttempt = UUID()
    }

    /// При возврате на список оставляет уже полученные письма на месте.
    func loadInbox(attempt: UUID) async {
        guard !Task.isCancelled, attempt == inboxAttempt, status == .loading else { return }
        guard scopeID == source.scopeID else {
            status = .denied
            return
        }

        let operation = UUID()
        inboxOperation = operation
        Self.log.debug("Inbox started op_id=\(operation, privacy: .public)")
        defer { Self.log.debug("Inbox finished op_id=\(operation, privacy: .public)") }
        do {
            let inbox = try await source.loadInbox()
            guard acceptsInbox(attempt: attempt, operation: operation) else { return }
            switch inbox {
            case .unconfigured:
                status = .unconfigured
            case let .page(page):
                status = .ready
                append(page)
            }
        } catch {
            guard acceptsInbox(attempt: attempt, operation: operation) else { return }
            status = losesAccess(error) ? .denied : .failed
        }
    }

    /// Дозагружает страницу и оставляет текущую при временной ошибке.
    func loadNextPage(attempt: UUID) async {
        guard !Task.isCancelled, attempt == pageAttempt, paging == .loading, let nextPage else { return }

        let operation = UUID()
        pageOperation = operation
        Self.log.debug("Inbox page started op_id=\(operation, privacy: .public)")
        defer { Self.log.debug("Inbox page finished op_id=\(operation, privacy: .public)") }
        do {
            let page = try await nextPage()
            guard acceptsPage(attempt: attempt, operation: operation) else { return }
            append(page)
            paging = .idle
        } catch {
            guard acceptsPage(attempt: attempt, operation: operation) else { return }
            if losesAccess(error) {
                rows.removeAll()
                self.nextPage = nil
                paging = .idle
                status = .denied
            } else {
                paging = .failed
            }
        }
        pageAttempt = nil
    }

    /// Одно письмо может оказаться на границе двух страниц после обновления сервера.
    private func append(_ page: WorkspaceMailPage) {
        var seen = Set(rows.map(\.id))
        rows += page.rows.filter { seen.insert($0.id).inserted }
        nextPage = page.next
    }

    /// Отбрасывает ответ, если Swift отменил ожидание или начал новый запрос.
    private func acceptsInbox(attempt: UUID, operation: UUID) -> Bool {
        !Task.isCancelled && inboxAttempt == attempt && inboxOperation == operation
    }

    /// Отбрасывает поздний ответ предыдущей попытки продолжить список.
    private func acceptsPage(attempt: UUID, operation: UUID) -> Bool {
        !Task.isCancelled && pageAttempt == attempt && pageOperation == operation
    }

    /// Ошибки доступа очищают отображаемый список и закрывают продолжение.
    private func losesAccess(_ error: any Error) -> Bool {
        let reason = error as? WorkspaceMailSourceError
        return reason == .denied || reason == .staleSession
    }
}
