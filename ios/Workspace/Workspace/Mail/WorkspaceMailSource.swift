import Foundation

/// Единственная точка подключения списка входящих для выбранного сеанса.
struct WorkspaceMailSource: Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let loadInbox: @Sendable () async throws -> WorkspaceMailInbox
}

/// Ядро отличает отсутствие настройки от настроенного, но пустого ящика.
enum WorkspaceMailInbox: Sendable {
    case unconfigured
    case page(WorkspaceMailPage)
}

/// Строки в порядке ядра и команда продолжения с его непрозрачным курсором.
struct WorkspaceMailPage: Sendable {
    let rows: [WorkspaceMailRow]
    let next: (@Sendable () async throws -> WorkspaceMailPage)?
}

/// Список передаёт в чтение только ссылку исходной строки из этого сеанса.
struct WorkspaceMailRow: Identifiable, Sendable {
    let id: String
    let from: String
    let subject: String?
    let preview: String?
    let date: Date?
    let isRead: Bool
    let loadDetail: @Sendable () async throws -> WorkspaceMailDetail
}

/// Содержимое передаётся готовым обычным текстом без ресурсов письма.
struct WorkspaceMailDetail: Sendable {
    let from: String
    let subject: String?
    let date: Date?
    let to: [String]
    let cc: [String]
    let body: String?
}

/// Причины, которые меняют доступность повторной попытки.
enum WorkspaceMailSourceError: Error, Equatable {
    case denied
    case staleSession
    case notFound
    case unavailable
}

extension WorkspaceMailSource {
    /// Привязывает все чтения к подтверждённому владельцу и поколению из оболочки.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        let reader = WorkspaceLiveMailReader(auth: auth, owner: owner, generation: generation)
        let scopeID = WorkspaceSignedInScope(context: owner, generation: generation, projectName: nil).id
        return Self(scopeID: scopeID) { try await reader.loadInbox() }
    }
}

/// Держит ссылки ядра в замыканиях, доступных только из исходного списка.
private struct WorkspaceLiveMailReader: Sendable {
    let auth: MobileAuth
    let owner: OwnerContext
    let generation: UInt64

    func loadInbox() async throws -> WorkspaceMailInbox {
        do {
            switch try await auth.loadMailInbox(owner: owner, generation: generation) {
            case .unconfigured: return .unconfigured
            case let .page(page): return .page(mapPage(page))
            }
        } catch {
            throw mapError(error)
        }
    }

    private func loadMore(_ cursor: MobileMailCursor) async throws -> WorkspaceMailPage {
        do {
            return mapPage(try await auth.loadMoreMail(owner: owner, generation: generation, cursor: cursor))
        } catch {
            throw mapError(error)
        }
    }

    private func loadDetail(_ message: MobileMailMessageRef) async throws -> WorkspaceMailDetail {
        do {
            let item = try await auth.loadMailMessage(owner: owner, generation: generation, message: message)
            return WorkspaceMailDetail(
                from: item.row.fromAddress,
                subject: item.row.subject,
                date: mailDate(item.row),
                to: item.toAddresses,
                cc: item.ccAddresses,
                body: item.body
            )
        } catch {
            throw mapError(error)
        }
    }

    /// Привязывает продолжение и чтение к непрозрачным ссылкам ядра.
    private func mapPage(_ page: MobileMailPage) -> WorkspaceMailPage {
        let next: (@Sendable () async throws -> WorkspaceMailPage)?
        if let cursor = page.next {
            next = { try await loadMore(cursor) }
        } else {
            next = nil
        }

        let rows = page.rows.map { row in
            WorkspaceMailRow(
                id: row.id,
                from: row.fromAddress,
                subject: row.subject,
                preview: row.preview,
                date: mailDate(row),
                isRead: row.read,
                loadDetail: { [message = row.message] in try await loadDetail(message) }
            )
        }
        return WorkspaceMailPage(rows: rows, next: next)
    }

    /// Использует время отправки, если оно доступно, иначе дату записи.
    private func mailDate(_ row: MobileMailRow) -> Date? {
        row.sentAt.flatMap(workspaceMessengerDate) ?? workspaceMessengerDate(row.createdAt)
    }

    /// UI получает только известный класс ошибки без деталей транспорта.
    private func mapError(_ error: any Error) -> WorkspaceMailSourceError {
        switch error as? MobileMailError {
        case .Denied: .denied
        case .StaleSession: .staleSession
        case .NotFound: .notFound
        case .Unavailable, nil: .unavailable
        }
    }
}
