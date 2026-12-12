import Foundation
import Observation

/// История принадлежит одному чату, владельцу проекта и поколению сессии.
struct WorkspaceHistoryRoute: Hashable, Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    enum Conversation: Hashable, Sendable {
        case direct(WorkspaceChatListRow.ID)
        case topic(streamID: UUID, topicID: UUID)
    }

    let conversation: Conversation

    /// Сохраняет прежний адрес личного чата.
    init(scopeID: WorkspaceSignedInScope.ID, chatID: WorkspaceChatListRow.ID) {
        self.scopeID = scopeID
        conversation = .direct(chatID)
    }

    /// Различает темы одного канала в подписках, состоянии экрана и навигации.
    init(scopeID: WorkspaceSignedInScope.ID, streamID: UUID, topicID: UUID) {
        self.scopeID = scopeID
        conversation = .topic(streamID: streamID, topicID: topicID)
    }
}

/// Строка истории в порядке, который определило ядро.
struct WorkspaceHistoryRow: Identifiable, Equatable, Sendable {
    enum Direction: Equatable, Sendable {
        case incoming
        case outgoing
    }

    enum Delivery: Equatable, Sendable {
        case confirmed
        case waiting
        case sending
        case unknown
        case blocked
        case rejected
    }

    let id: String
    let body: String
    let sentAt: Date?
    let direction: Direction
    let delivery: Delivery
    var reactions: [WorkspaceMessageReaction] = []
    var editable = false
    var updatedAt: String? = nil
    var receivedAttachments: [WorkspaceReceivedAttachment] = []

    /// Связывает подтверждённую строку с маршрутом, из которого она получена.
    func actions(in route: WorkspaceHistoryRoute, enabled: Bool) -> WorkspaceMessageActions? {
        guard delivery == .confirmed else { return nil }
        return .init(
            target: .init(route: route, messageID: id),
            reactions: reactions,
            quickEmoji: WorkspaceMessageReactionEmoji.quick,
            allowsReactions: enabled,
            editableText: enabled && editable ? body : nil
        )
    }
}

/// Снимок видимой истории, уже проверенной ядром на доступность.
struct WorkspaceHistorySnapshot: Sendable {
    enum Status: Equatable, Sendable {
        case loading
        case ready
        case failed
        case accessLost
    }

    enum Older: Equatable, Sendable {
        case available
        case loading
        case end
    }

    let route: WorkspaceHistoryRoute
    let status: Status
    let older: Older
    let composer: WorkspaceTextComposerAvailability
    let rows: [WorkspaceHistoryRow]
}

/// Поток и команды одного открытия истории. Close прерывает next и допускает повтор.
struct WorkspaceHistorySubscription: Sendable {
    let next: @Sendable () async -> WorkspaceHistorySnapshot?
    let close: @Sendable () -> Void
    let loadOlder: @Sendable () async throws -> Void
    let retry: @Sendable () async throws -> Void
    let sendText: @Sendable (String) async throws -> String
    var toggleReaction: @Sendable (String, String) async throws -> Void = { _, _ in
        throw WorkspaceMessageActionFailure.unavailable
    }
    var startAttachmentUpload: WorkspaceAttachmentDraftModel.StartUpload? = nil
    var receivedAttachmentPreview: WorkspaceReceivedAttachmentPreviewSource? = nil
    var editText: @Sendable (String, String, String?, String) async throws -> Void = { _, _, _, _ in
        throw WorkspaceMessageActionFailure.unavailable
    }
}

/// Ошибки действий, которые можно безопасно показать без данных сервера.
enum WorkspaceMessageActionFailure: Error, Equatable {
    case unavailable
    case stale
    case unconfirmed
    case failed

    var message: String {
        switch self {
        case .unavailable: String(localized: "This action is unavailable for the message.")
        case .stale: String(localized: "The message changed. Close editing and open it again.")
        case .unconfirmed: String(localized: "The change couldn’t be confirmed. Check the message in the conversation.")
        case .failed: String(localized: "Couldn’t update the message. Try again.")
        }
    }
}

/// Источник привязывается к маршруту при создании экрана.
struct WorkspaceHistorySource: Sendable {
    var attachmentPolicy: WorkspaceAttachmentPolicy? = nil
    let subscribe: @Sendable () async throws -> WorkspaceHistorySubscription
}

/// Применяет снимки только пока экран слушает актуальный маршрут.
@MainActor
@Observable
final class WorkspaceHistoryModel {
    enum Command: Equatable {
        case loadOlder
        case retry
    }

    let composer: WorkspaceTextComposerModel
    let attachment: WorkspaceAttachmentDraftModel?

    private let route: WorkspaceHistoryRoute
    private let source: WorkspaceHistorySource
    @ObservationIgnored private var currentObservation: UUID?
    @ObservationIgnored private var subscription: WorkspaceHistorySubscription?

    private(set) var attempt = UUID()
    private(set) var command: Command?
    private(set) var status: WorkspaceHistorySnapshot.Status = .loading
    private(set) var older: WorkspaceHistorySnapshot.Older = .end
    private(set) var receivedAttachmentPreview: WorkspaceReceivedAttachmentPreviewModel?
    private(set) var rows: [WorkspaceHistoryRow] = []
    private(set) var pendingActions: Set<WorkspaceMessageActions.Request> = []
    private(set) var editMode: WorkspaceMessageEditMode?
    private(set) var actionFailure: WorkspaceMessageActionFailure?
    @ObservationIgnored private var editUpdatedAt: String?

    /// Начинает с загрузки для указанного чата.
    init(route: WorkspaceHistoryRoute, source: WorkspaceHistorySource) {
        self.route = route
        self.source = source
        composer = WorkspaceTextComposerModel(route: route)
        attachment = source.attachmentPolicy.map { .init(route: route, policy: $0) }
    }

    /// Привязывает подписку и её отмену к задаче экрана.
    func observe(attempt expectedAttempt: UUID) async {
        guard expectedAttempt == attempt, !Task.isCancelled, status != .accessLost else { return }
        let observation = UUID()
        currentObservation = observation
        receivedAttachmentPreview?.setAccess(false)
        receivedAttachmentPreview = nil
        subscription?.close()
        subscription = nil
        command = nil
        resetActions()
        status = .loading
        older = .end
        rows = []
        composer.updateAvailability(.checking)
        attachment?.updateAvailability(false)
        attachment?.remove()
        attachment?.bindUpload(nil)

        defer {
            if currentObservation == observation {
                currentObservation = nil
                receivedAttachmentPreview?.setAccess(false)
                receivedAttachmentPreview = nil
                subscription = nil
                command = nil
                resetActions()
                if status != .accessLost { composer.updateAvailability(.checking) }
                attachment?.updateAvailability(false)
                attachment?.remove()
                attachment?.bindUpload(nil)
            }
        }

        do {
            let opened = try await source.subscribe()
            defer { opened.close() }
            guard accepts(observation) else { return }
            subscription = opened
            receivedAttachmentPreview = opened.receivedAttachmentPreview.map { .init(route: route, source: $0) }
            attachment?.bindUpload(opened.startAttachmentUpload)

            await withTaskCancellationHandler {
                while accepts(observation), let update = await opened.next() {
                    guard accepts(observation) else { return }
                    guard update.route == route else { continue }
                    apply(update)
                    if status == .accessLost { return }
                }
            } onCancel: {
                opened.close()
            }
        } catch {
            // Открывшийся заново экран получит свежий снимок при повторе.
        }

        guard currentObservation == observation else { return }
        guard !Task.isCancelled, status != .accessLost else { return }

        // Закрытый поток больше не подтверждает, что историю можно показывать.
        rows = []
        older = .end
        status = .failed
    }

    /// Передаёт текст ядру через активную подписку на точный маршрут.
    func sendText(_ markdown: String) async throws -> String {
        guard let subscription, let observation = currentObservation, accepts(observation),
              composer.availability == .ready else { throw WorkspaceTextComposerFailure.unavailable }
        return try await subscription.sendText(markdown)
    }

    /// Использует текущий статус подписки, чтобы старые строки не давали доступ к командам.
    func actions(for row: WorkspaceHistoryRow) -> WorkspaceMessageActions? {
        row.actions(in: route, enabled: status == .ready)
    }

    /// Открывает только ссылку текущей истории, включая точный маршрут и сообщение.
    func openReceivedAttachment(_ attachment: WorkspaceReceivedAttachment, in row: WorkspaceHistoryRow) {
        receivedAttachmentPreview?.open(.init(route: route, messageID: row.id, referenceID: attachment.id))
    }

    /// Повторно проверяет строку и отправляет команду по подписке этого экрана.
    func perform(_ request: WorkspaceMessageActions.Request) async {
        guard request.target.route == route, status == .ready,
              let observation = currentObservation, accepts(observation), let subscription,
              let row = rows.first(where: { $0.id == request.target.messageID }),
              let actions = actions(for: row) else { return }

        switch request.action {
        case .edit:
            guard !pendingActions.contains(request),
                  let mode = WorkspaceMessageEditMode(actions: actions, route: route) else { return }
            actionFailure = nil
            editUpdatedAt = row.updatedAt
            editMode = mode
        case let .reaction(emojiID, _):
            guard let emoji = (actions.reactions.map(\.emoji) + actions.quickEmoji)
                .first(where: { $0.id == emojiID }),
                  actions.toggle(emoji) == request,
                  !actions.isReactionPending(emojiID, in: pendingActions) else { return }
            pendingActions.insert(request)
            actionFailure = nil
            do {
                try await subscription.toggleReaction(row.id, emojiID)
            } catch {
                if accepts(observation) && status != .accessLost {
                    actionFailure = error as? WorkspaceMessageActionFailure ?? .failed
                }
            }
            if accepts(observation) { pendingActions.remove(request) }
        }
    }

    var isSavingEdit: Bool {
        guard let mode = editMode else { return false }
        return pendingActions.contains(.init(target: mode.target, action: .edit))
    }

    /// Правит только буфер изменения уже отправленного сообщения.
    func updateEditText(_ text: String) {
        editMode?.updateText(text)
    }

    /// Возвращается к черновику отправки, который жил отдельно.
    func cancelEdit() {
        editMode = nil
        editUpdatedAt = nil
        actionFailure = nil
    }

    /// Отправляет исходный текст и версию, чтобы Core не мог затереть более новую правку.
    func saveEdit() async {
        guard status == .ready, let mode = editMode, mode.canSave, mode.target.route == route,
              let observation = currentObservation, accepts(observation), let subscription else { return }
        let request = WorkspaceMessageActions.Request(target: mode.target, action: .edit)
        guard !pendingActions.contains(request) else { return }
        let updatedAt = editUpdatedAt
        guard let row = rows.first(where: { $0.id == mode.target.messageID }),
              row.body == mode.originalText, row.updatedAt == updatedAt else {
            actionFailure = .stale
            return
        }
        guard actions(for: row)?.editRequest == request else {
            actionFailure = .unavailable
            return
        }
        pendingActions.insert(request)
        actionFailure = nil
        defer {
            if accepts(observation) { pendingActions.remove(request) }
        }
        do {
            try await subscription.editText(row.id, mode.originalText, updatedAt, mode.text)
            if accepts(observation), editMode?.revision == mode.revision { cancelEdit() }
        } catch {
            if accepts(observation), editMode?.revision == mode.revision {
                actionFailure = error as? WorkspaceMessageActionFailure ?? .failed
            }
        }
    }

    /// Убирает состояние действий при закрытии подписки или потере доступа.
    private func resetActions() {
        pendingActions = []
        cancelEdit()
    }

    /// Запрашивает предыдущую страницу один раз до ответа ядра.
    func loadOlder() {
        guard status == .ready, older == .available, command == nil, subscription != nil else { return }
        command = .loadOlder
    }

    /// Повторяет операцию ядра или заново открывает закрытый поток.
    func retry() {
        guard status == .failed, command == nil else { return }
        if subscription != nil {
            command = .retry
        } else {
            status = .loading
            attempt = UUID()
        }
    }

    /// Выполняет команду только для подписки, которая была активна при её запуске.
    func run(_ expectedCommand: Command) async {
        guard command == expectedCommand, let subscription, let observation = currentObservation,
              accepts(observation) else { return }

        do {
            switch expectedCommand {
            case .loadOlder: try await subscription.loadOlder()
            case .retry: try await subscription.retry()
            }
        } catch {
            guard accepts(observation), status != .accessLost, command == expectedCommand else { return }
            status = .failed
            receivedAttachmentPreview?.setAccess(false)
            attachment?.updateAvailability(false)
        }

        guard accepts(observation), command == expectedCommand else { return }
        command = nil
    }

    /// Сравнивает жизнь подписки даже при повторном входе в тот же чат.
    private func accepts(_ observation: UUID) -> Bool {
        currentObservation == observation && !Task.isCancelled
    }

    /// Скрывает содержимое сразу при отзыве доступа, включая уже отрисованные строки.
    private func apply(_ update: WorkspaceHistorySnapshot) {
        status = update.status
        if status == .ready {
            let targets = update.rows.flatMap { row in
                row.receivedAttachments.map {
                    WorkspaceReceivedAttachmentTarget(route: route, messageID: row.id, referenceID: $0.id)
                }
            }
            receivedAttachmentPreview?.synchronize(visibleTargets: Set(targets))
        }
        receivedAttachmentPreview?.setAccess(status == .ready)
        if status == .accessLost {
            rows = []
            older = .end
            command = nil
            resetActions()
            composer.invalidate()
            attachment?.invalidate()
        } else {
            composer.updateAvailability(update.composer)
            let canAttach = update.status == .ready && update.composer == .ready
                && subscription?.startAttachmentUpload != nil
            attachment?.updateAvailability(canAttach)
            rows = update.rows
            older = update.older
        }
    }
}
