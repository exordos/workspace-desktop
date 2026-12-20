import Foundation
import Observation

/// Упорядоченная папка каталога. Системный список имеет собственный ключ.
struct WorkspaceFolderChannelFolder: Identifiable, Equatable, Sendable {
    enum ID: Hashable, Sendable {
        case allChats
        case folder(UUID)

        var uuid: UUID {
            switch self {
            case .allChats: UUID(uuid: (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))
            case let .folder(id): id
            }
        }
    }

    let id: ID
    let title: String
    let unreadCount: UInt64?
    let rows: [WorkspaceFolderChannelRow]
    var isCustom = false
    var allowsPin = false
    var items: [WorkspaceFolderChannelRow.ID: WorkspaceFolderChannelItem] = [:]
}

/// Связь между разговором и одной папкой. Один разговор имеет разные связи в разных папках.
struct WorkspaceFolderChannelItem: Equatable, Sendable {
    let id: String
    let pinned: Bool
}

/// Тип строки различает личный разговор и канал с темами.
enum WorkspaceFolderChannelRow: Identifiable, Equatable, Sendable {
    enum ID: Hashable, Sendable {
        case chat(WorkspaceChatListRow.ID)
        case channel(UUID)
    }

    case chat(WorkspaceChatListRow, unreadCount: UInt64?)
    case channel(WorkspaceFolderChannelChannel)

    var streamID: String {
        switch self {
        case let .chat(chat, _): chat.id.rawValue
        case let .channel(channel): channel.id.uuidString
        }
    }

    var title: String {
        switch self {
        case let .chat(chat, _): chat.title
        case let .channel(channel): channel.title
        }
    }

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
    var author: String? = nil
}

/// Данные строки темы. Отсутствие счётчика означает неизвестное значение.
struct WorkspaceFolderChannelTopic: Identifiable, Equatable, Sendable {
    let id: UUID
    let title: String
    let preview: String?
    let lastMessageAt: Date?
    let unreadCount: UInt64?
    var author: String? = nil
    var color: UInt32? = nil
    var notificationMode: MobileTopicNotificationMode? = nil
    var notificationChoices: [MobileTopicNotificationMode] = []
}

/// Адрес выбранной темы для открытия её истории в оболочке.
struct WorkspaceFolderChannelTopicSelection: Equatable, Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let streamID: UUID
    let topicID: UUID
    let channelTitle: String
    let topicTitle: String
    var topicColor: UInt32? = nil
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

/// Команды работают с одним владельцем и поколением сессии.
struct WorkspaceFolderChannelSource: Sendable {
    let subscribe: @Sendable () async throws -> WorkspaceFolderChannelSubscription
    let retry: @Sendable () async throws -> Void // Возвращается после публикации состояния.
    var execute: (@MainActor @Sendable (MobileFolderCommand) async throws -> Void)? = nil
    var createTopic: (@Sendable (UUID, UUID, String) async throws -> Void)? = nil
    var renameTopic: (@Sendable (UUID, UUID, String) async throws -> Void)? = nil
    var setTopicNotifications: (@Sendable (UUID, UUID, MobileTopicNotificationMode) async throws -> Void)? = nil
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
    // Неоднозначный результат сохраняет UUID для повторной отправки того же имени.
    @ObservationIgnored private var topicAttempts: [TopicAttemptKey: TopicAttempt] = [:]

    private struct TopicAttemptKey: Hashable {
        let streamID: UUID
        let name: String
    }

    private struct TopicAttempt {
        let id: UUID
        var task: Task<Void, any Error>?
        var requestID: UUID?
    }

    private(set) var attempt = UUID()
    private(set) var status: WorkspaceFolderChannelSnapshot.Status = .loading
    private(set) var folders: [WorkspaceFolderChannelFolder] = []
    private(set) var hasFolderList = false
    private(set) var activeFolderID: WorkspaceFolderChannelFolder.ID = .allChats

    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceFolderChannelSource) {
        self.scopeID = scopeID
        self.source = source
    }

    func accepts(scopeID: WorkspaceSignedInScope.ID) -> Bool {
        self.scopeID == scopeID && status == .ready
    }

    var canManageFolders: Bool {
        source.execute != nil && hasFolderList && status == .ready
    }

    /// Сверяет маршрут на входе. Применение результата к экрану зависит от его запроса.
    func execute(_ command: MobileFolderCommand, scopeID: WorkspaceSignedInScope.ID) async throws {
        guard !Task.isCancelled, scopeID == self.scopeID, canManageFolders,
              let execute = source.execute else {
            throw MobileFolderCommandError.StaleSession
        }
        try await execute(command)
    }

    var canCreateTopic: Bool { status == .ready && source.createTopic != nil }

    /// Повторяет неоднозначную попытку с прежним UUID, даже после закрытия формы.
    func createTopic(streamID: UUID, name: String) async throws {
        guard status == .ready, channel(id: streamID) != nil, let create = source.createTopic else {
            throw MobileDirectChatError.StaleSession
        }
        let key = TopicAttemptKey(streamID: streamID, name: name.trimmingCharacters(in: .whitespacesAndNewlines))
        var attempt = topicAttempts[key] ?? TopicAttempt(id: UUID(), task: nil, requestID: nil)
        if attempt.task == nil {
            let id = attempt.id
            attempt.requestID = UUID()
            attempt.task = Task { try await create(streamID, id, key.name) }
            topicAttempts[key] = attempt
        }
        guard let task = attempt.task else { return }
        do {
            try await task.value
            // Сохраняем успешный ответ до появления именно этой темы в снимке.
            if topicAttempts[key]?.id == attempt.id && topicAttempts[key]?.requestID == attempt.requestID,
               channel(id: streamID)?.topics.contains(where: { $0.id == attempt.id }) == true {
                topicAttempts[key] = nil
            }
        } catch {
            if topicAttempts[key]?.id == attempt.id && topicAttempts[key]?.requestID == attempt.requestID {
                if (error as? MobileDirectChatError) == .Rejected {
                    topicAttempts[key] = nil
                } else {
                    topicAttempts[key]?.task = nil
                    topicAttempts[key]?.requestID = nil
                }
            }
            throw error
        }
    }

    /// Передаёт выбранную настройку для темы актуального канала.
    func setTopicNotifications(streamID: UUID, topicID: UUID, mode: MobileTopicNotificationMode) async throws {
        guard status == .ready, topicSelection(streamID: streamID, topicID: topicID) != nil,
              let set = source.setTopicNotifications else { throw MobileDirectChatError.StaleSession }
        try await set(streamID, topicID, mode)
    }

    var canRenameTopic: Bool { status == .ready && source.renameTopic != nil }

    /// Проверяет доступность темы перед передачей нового названия в Core.
    func renameTopic(streamID: UUID, topicID: UUID, name: String) async throws {
        guard status == .ready, topicSelection(streamID: streamID, topicID: topicID) != nil,
              let rename = source.renameTopic else { throw MobileDirectChatError.StaleSession }
        try await rename(streamID, topicID, name.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    /// Возвращает пользовательские папки, в которых нет этого разговора.
    func availableFolders(for row: WorkspaceFolderChannelRow.ID) -> [WorkspaceFolderChannelFolder] {
        folders.filter { folder in folder.isCustom && !folder.rows.contains { $0.id == row } }
    }

    /// Повторно запрашивает снимок Core вручную после ошибки или выхода на связь.
    func refresh() async {
        if status == .failed {
            retry()
        } else {
            do {
                try await source.retry()
            } catch {
                guard !Task.isCancelled else { return }
                status = .failed
            }
        }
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
            topicTitle: topic.title,
            topicColor: topic.color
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
        if status == .ready {
            topicAttempts = topicAttempts.filter { key, attempt in
                channel(id: key.streamID)?.topics.contains(where: { $0.id == attempt.id }) != true
            }
        }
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

/// Проверяет строку и темы общим правилом поиска ядра.
func workspaceCatalogSearchMatches(_ row: WorkspaceFolderChannelRow, query: String) -> Bool {
    func matches(_ text: String?) -> Bool {
        text.map { mobileCatalogMatches(query: query, text: $0) } ?? false
    }
    switch row {
    case let .chat(chat, _):
        return matches(chat.title) || matches(chat.peerUsername) || matches(chat.peerEmail)
    case let .channel(channel):
        return matches(channel.title) || channel.topics.contains { matches($0.title) }
    }
}

/// Разделяет результаты по выбранной папке и остальному каталогу без повторов.
func workspaceCatalogSearchSections(
    current: WorkspaceFolderChannelFolder?, all: WorkspaceFolderChannelFolder?, query: String
) -> (inside: [WorkspaceFolderChannelRow], outside: [WorkspaceFolderChannelRow]) {
    let selected = Set(current?.rows.map(\.id) ?? [])
    let inside = (current?.rows ?? []).filter { workspaceCatalogSearchMatches($0, query: query) }
    let outside = current?.id == .allChats ? [] : (all?.rows ?? []).filter {
        !selected.contains($0.id) && workspaceCatalogSearchMatches($0, query: query)
    }
    return (inside, outside)
}
