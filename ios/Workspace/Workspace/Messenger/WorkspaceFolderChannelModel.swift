import Foundation
import Observation

/// Упорядоченная папка каталога. Системный список имеет собственный ключ.
struct WorkspaceFolderChannelFolder: Identifiable, Equatable, Sendable {
    enum ID: Hashable, Sendable {
        case allChats
        case folder(UUID)
    }

    let id: ID
    let title: String
    let unreadCount: UInt64?
    let rows: [WorkspaceFolderChannelRow]
}

/// Тип строки различает личный разговор и канал с темами.
enum WorkspaceFolderChannelRow: Identifiable, Equatable, Sendable {
    enum ID: Hashable, Sendable {
        case chat(WorkspaceChatListRow.ID)
        case channel(UUID)
    }

    case chat(WorkspaceChatListRow, unreadCount: UInt64?)
    case channel(WorkspaceFolderChannelChannel)

    var id: ID {
        switch self {
        case let .chat(row, _): .chat(row.id)
        case let .channel(channel): .channel(channel.id)
        }
    }
}

/// Канал и доступные темы в порядке каталога.
struct WorkspaceFolderChannelChannel: Identifiable, Equatable, Sendable {
    let id: UUID
    let title: String
    let preview: String?
    let lastMessageAt: Date?
    let unreadCount: UInt64?
    let topics: [WorkspaceFolderChannelTopic]
}

/// Данные строки темы. Отсутствие счётчика означает неизвестное значение.
struct WorkspaceFolderChannelTopic: Identifiable, Equatable, Sendable {
    let id: UUID
    let title: String
    let preview: String?
    let lastMessageAt: Date?
    let unreadCount: UInt64?
}

/// Адрес выбранной темы для открытия её истории в оболочке.
struct WorkspaceFolderChannelTopicSelection: Equatable, Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let streamID: UUID
    let topicID: UUID
    let channelTitle: String
    let topicTitle: String
}

/// Снимок уже проверен ядром на права, видимость и порядок строк.
struct WorkspaceFolderChannelSnapshot: Sendable {
    enum Status: Equatable, Sendable {
        case loading
        case ready
        case failed
    }

    let scopeID: WorkspaceSignedInScope.ID
    let status: Status
    let folders: [WorkspaceFolderChannelFolder]? // nil означает отсутствие полного списка.
    var allChats: WorkspaceFolderChannelFolder? = nil // Отдельный список из текущего каталога.
}

/// Подписка на каталог. Close прерывает next и допускает повтор.
struct WorkspaceFolderChannelSubscription: Sendable {
    let next: @Sendable () async -> WorkspaceFolderChannelSnapshot?
    let close: @Sendable () -> Void
}

/// Обе команды работают с одним владельцем и поколением сессии.
struct WorkspaceFolderChannelSource: Sendable {
    let subscribe: @Sendable () async throws -> WorkspaceFolderChannelSubscription
    let retry: @Sendable () async throws -> Void // Возвращается после публикации состояния.
}

/// Хранит выбранную папку, пока стек показывает её канал или тему.
@MainActor
@Observable
final class WorkspaceFolderChannelModel {
    private let scopeID: WorkspaceSignedInScope.ID
    private let source: WorkspaceFolderChannelSource

    @ObservationIgnored private var currentObservation: UUID?
    @ObservationIgnored private var currentSubscription: WorkspaceFolderChannelSubscription?
    @ObservationIgnored private var retryRequest: Task<Void, any Error>?

    private(set) var attempt = UUID()
    private(set) var status: WorkspaceFolderChannelSnapshot.Status = .loading
    private(set) var folders: [WorkspaceFolderChannelFolder] = []
    private(set) var hasFolderList = false
    private(set) var activeFolderID: WorkspaceFolderChannelFolder.ID = .allChats

    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceFolderChannelSource) {
        self.scopeID = scopeID
        self.source = source
    }

    var activeFolder: WorkspaceFolderChannelFolder? {
        folders.first { $0.id == activeFolderID }
    }

    func selectFolder(_ id: WorkspaceFolderChannelFolder.ID) {
        guard folders.contains(where: { $0.id == id }) else { return }
        activeFolderID = id
    }

    /// Берёт личный разговор из текущего каталога после изменения доступности.
    func chat(id: WorkspaceChatListRow.ID) -> WorkspaceChatListRow? {
        for folder in folders {
            for row in folder.rows {
                if case let .chat(chat, _) = row, chat.id == id { return chat }
            }
        }
        return nil
    }

    /// Проверяет путь по текущему снимку, даже если исходный список уже закрыт.
    func channel(id: UUID) -> WorkspaceFolderChannelChannel? {
        for folder in folders {
            for row in folder.rows {
                if case let .channel(channel) = row, channel.id == id { return channel }
            }
        }
        return nil
    }

    /// Выдаёт адрес только доступной темы указанного канала.
    func topicSelection(streamID: UUID, topicID: UUID) -> WorkspaceFolderChannelTopicSelection? {
        guard let channel = channel(id: streamID),
              let topic = channel.topics.first(where: { $0.id == topicID }) else { return nil }

        return .init(
            scopeID: scopeID,
            streamID: streamID,
            topicID: topicID,
            channelTitle: channel.title,
            topicTitle: topic.title
        )
    }

    /// Применяет полный состав, включая пустой список и удалённые строки.
    func apply(_ snapshot: WorkspaceFolderChannelSnapshot) {
        guard snapshot.scopeID == scopeID else { return }

        if let supplied = snapshot.folders {
            hasFolderList = true
            let latest = snapshot.allChats.map { [$0] + supplied } ?? supplied
            folders = latest
            if !latest.contains(where: { $0.id == activeFolderID }) {
                activeFolderID = latest.first(where: { $0.id == .allChats })?.id
                    ?? latest.first?.id
                    ?? .allChats
            }
        } else {
            clearFolders()
        }
        status = snapshot.status == .ready && snapshot.folders == nil ? .loading : snapshot.status
    }

    func retry() {
        guard status == .failed else { return }
        status = .loading
        retryRequest = Task { [source] in try await source.retry() }
        attempt = UUID()
    }

    /// Слушает обновления на видимом экране маршрута и закрывает прошлую подписку.
    func observe(attempt expectedAttempt: UUID) async {
        guard expectedAttempt == attempt, !Task.isCancelled else { return }

        let observation = UUID()
        currentObservation = observation
        currentSubscription?.close()
        currentSubscription = nil

        defer {
            if currentObservation == observation {
                currentSubscription = nil
            }
        }

        do {
            if let retryRequest {
                let result = await retryRequest.result
                guard accepts(attempt: expectedAttempt, observation: observation) else { return }
                self.retryRequest = nil
                try result.get()
            }

            let subscription = try await source.subscribe()
            defer { subscription.close() }

            guard accepts(attempt: expectedAttempt, observation: observation) else { return }
            currentSubscription = subscription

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
            // Ошибка команды и закрытие потока предлагают один и тот же повтор.
        }

        guard accepts(attempt: expectedAttempt, observation: observation) else { return }
        clearFolders()
        status = .failed
    }

    /// Убирает папки и вложенные маршруты, когда каталог перестаёт подтверждать их права.
    private func clearFolders() {
        hasFolderList = false
        folders = []
        activeFolderID = .allChats
    }

    private func accepts(attempt expectedAttempt: UUID, observation: UUID) -> Bool {
        attempt == expectedAttempt && currentObservation == observation && !Task.isCancelled
    }
}
