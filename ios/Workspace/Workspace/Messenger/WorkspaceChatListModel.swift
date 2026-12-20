import Foundation
import Observation

/// Данные строки, полученные из каталога текущего проекта.
struct WorkspaceChatListRow: Identifiable, Equatable, Sendable {
    /// Идентификатор личного чата для навигации.
    struct ID: Hashable, Sendable {
        let rawValue: String
    }

    let id: ID
    let title: String
    let preview: String?
    let lastMessageAt: Date?
    var peerID: String? = nil
    var defaultTopicID: UUID? = nil
    var peerUsername: String? = nil
    var peerEmail: String? = nil

    /// Преобразует идентификатор ядра в тип маршрута SwiftUI.
    init(id: String, title: String, preview: String?, lastMessageAt: Date?) {
        self.id = .init(rawValue: id)
        self.title = title
        self.preview = preview
        self.lastMessageAt = lastMessageAt
    }
}

/// Снимок каталога одного владельца и поколения сессии.
struct WorkspaceChatListSnapshot: Sendable {
    enum Status: Equatable, Sendable {
        case loading
        case ready
        case failed
    }

    let scopeID: WorkspaceSignedInScope.ID
    let status: Status
    let rows: [WorkspaceChatListRow]? // nil означает, что снимка строк ещё нет.
}

/// Ожидание снимков, которое можно прервать при закрытии экрана.
struct WorkspaceChatListSubscription: Sendable {
    let next: @Sendable () async -> WorkspaceChatListSnapshot?
    let close: @Sendable () -> Void // Безопасен при повторном вызове и одновременно с next.
}

/// Команды для владельца и поколения, с которыми открыт экран.
struct WorkspaceChatListSource: Sendable {
    let subscribe: @Sendable () async throws -> WorkspaceChatListSubscription
    let retry: @Sendable () async throws -> Void // Возвращается после публикации нового состояния.
}

/// Обновляет список только по снимкам текущей сессии и действующей подписки.
@MainActor
@Observable
final class WorkspaceChatListModel {
    private let scopeID: WorkspaceSignedInScope.ID
    private let source: WorkspaceChatListSource
    @ObservationIgnored private var activeObservation: UUID?
    private(set) var attempt = UUID()
    private(set) var status: WorkspaceChatListSnapshot.Status = .loading
    private(set) var rows: [WorkspaceChatListRow] = []
    @ObservationIgnored private var retryRequest: Task<Void, any Error>?

    /// Открывает экран без данных от предыдущей сессии.
    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceChatListSource) {
        self.scopeID = scopeID
        self.source = source
    }

    /// Повторяет загрузку с тем же владельцем, пока показана ошибка.
    func retry() {
        guard status == .failed else { return }
        status = .loading
        retryRequest = Task { [source] in try await source.retry() }
        attempt = UUID()
    }

    /// Слушает снимки, пока SwiftUI держит задачу экрана.
    func observe(attempt expectedAttempt: UUID) async {
        guard expectedAttempt == attempt, !Task.isCancelled else { return }
        let observation = UUID()
        activeObservation = observation

        do {
            if let retryRequest {
                // Та же команда действует при повторном появлении экрана до ответа Core.
                let result = await retryRequest.result
                guard accepts(attempt: expectedAttempt, observation: observation) else { return }
                self.retryRequest = nil
                try result.get()
            }
            guard accepts(attempt: expectedAttempt, observation: observation) else { return }
            let subscription = try await source.subscribe()
            defer { subscription.close() }

            await withTaskCancellationHandler {
                while accepts(attempt: expectedAttempt, observation: observation),
                      let update = await subscription.next() {
                    guard accepts(attempt: expectedAttempt, observation: observation) else { return }
                    apply(update)
                }
            } onCancel: {
                subscription.close()
            }
        } catch {
            // Ошибка команды и закрытие потока дают одно доступное действие повтора.
        }
        guard accepts(attempt: expectedAttempt, observation: observation) else { return }
        status = .failed
    }

    /// Проверяет поколение задачи, в том числе при повторном появлении того же экрана.
    private func accepts(attempt expectedAttempt: UUID, observation: UUID) -> Bool {
        attempt == expectedAttempt && activeObservation == observation && !Task.isCancelled
    }

    /// Сохраняет последние доступные строки на время загрузки или ошибки.
    private func apply(_ update: WorkspaceChatListSnapshot) {
        guard update.scopeID == scopeID else { return }
        if let snapshotRows = update.rows, update.status == .ready || !snapshotRows.isEmpty {
            rows = snapshotRows
        }
        // Только готовый снимок с массивом строк может подтвердить пустой список.
        status = update.status == .ready && update.rows == nil ? .loading : update.status
    }
}
