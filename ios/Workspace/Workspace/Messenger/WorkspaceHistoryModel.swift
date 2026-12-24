import Foundation
import Observation

/// История принадлежит одному чату, владельцу проекта и поколению сессии.
struct WorkspaceHistoryRoute: Hashable, Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    enum Conversation: Hashable, Sendable {
        case direct(WorkspaceChatListRow.ID)
        case directMention(WorkspaceChatListRow.ID, expectedTopicID: UUID)
        case topic(streamID: UUID, topicID: UUID)
    }

    let conversation: Conversation

    /// Сохраняет прежний адрес личного чата.
    init(scopeID: WorkspaceSignedInScope.ID, chatID: WorkspaceChatListRow.ID) {
        self.scopeID = scopeID
        conversation = .direct(chatID)
    }

    /// Сохраняет ожидаемую тему упоминания для повторной проверки при открытии.
    init(scopeID: WorkspaceSignedInScope.ID, chatID: WorkspaceChatListRow.ID, expectedTopicID: UUID) {
        self.scopeID = scopeID
        conversation = .directMention(chatID, expectedTopicID: expectedTopicID)
    }

    /// Различает темы одного канала в подписках, состоянии экрана и навигации.
    init(scopeID: WorkspaceSignedInScope.ID, streamID: UUID, topicID: UUID) {
        self.scopeID = scopeID
        conversation = .topic(streamID: streamID, topicID: topicID)
    }
}

/// Отдельно разобранный Core заголовок ответа с адресом его оригинала.
struct WorkspaceQuoteHeader: Equatable, Sendable {
    let sourceID: String
    let author: String
    let fragment: String?
    let answer: String
}

/// Текст или самостоятельная цитата из подтверждённого сообщения.
enum WorkspaceQuoteBlock: Equatable, Sendable {
    case text(String)
    case quote(sourceID: String, author: String, fragment: String?)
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

    enum Protection: Equatable, Sendable {
        case plain, locked, decrypted, keyRequest, keyRequested, keyGranted, keyRejected, keyAnnounced
    }

    let id: String
    var callID: String? = nil
    var callTopicID: String? = nil
    let body: String
    let sentAt: Date?
    let direction: Direction
    var protection: Protection = .plain
    enum KeyRequestState: Equatable, Sendable {
        case none, sending, requested, rejected
    }

    var protectionKeyID: String? = nil
    var protectionTopicID: String? = nil
    var keyRequestID: String? = nil
    var keyRequestState: KeyRequestState = .none
    var authorID: String? = nil
    let delivery: Delivery
    var reactions: [WorkspaceMessageReaction] = []
    var starred: Bool? = nil
    var unread = false
    var editable = false
    var deletable = false
    var copyLink = false
    var forwardable = false
    var forwardCard: MobileForwardCard? = nil
    var updatedAt: String? = nil
    var replyTopic: String? = nil
    var renderBody: String? = nil
    var quote: WorkspaceQuoteHeader? = nil
    var quoteBlocks: [WorkspaceQuoteBlock]? = nil
    var receivedAttachments: [WorkspaceReceivedAttachment] = []

    /// Возвращает UUID подтверждённой нативной карточки для входа во встречу.
    var nativeCallID: String? {
        guard delivery == .confirmed, protection == .plain,
              let callID, UUID(uuidString: callID) != nil else { return nil }
        return callID
    }

    /// Связывает подтверждённую строку с маршрутом, из которого она получена.
    func actions(in route: WorkspaceHistoryRoute, enabled: Bool) -> WorkspaceMessageActions? {
        guard delivery == .confirmed, protection == .plain else { return nil }
        return .init(
            target: .init(route: route, messageID: id),
            reactions: reactions,
            quickEmoji: WorkspaceMessageReactionEmoji.quick,
            allowsReactions: enabled,
            editableText: enabled && editable ? body : nil,
            canDelete: enabled && deletable,
            canCopyLink: enabled && copyLink,
            starred: enabled ? starred : nil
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
    var quickReactions: [WorkspaceMessageReactionEmoji] = []
    var protectedChat = false
    var olderRevision: UInt64 = 0
    var replyTopic: String? = nil
    var firstUnreadPosition: WorkspaceFirstUnreadPosition? = nil
}

/// Цель прокрутки, подтверждаемая только после измерения строки.
struct WorkspaceFirstUnreadPosition: Equatable, Sendable {
    let token: UInt64
    let messageID: String
}

/// Поток и команды одного открытия истории. Close прерывает next и допускает повтор.
struct WorkspaceHistorySubscription: Sendable {
    let next: @Sendable () async -> WorkspaceHistorySnapshot?
    let close: @Sendable () -> Void
    let loadOlder: @Sendable () async throws -> Void
    let retry: @Sendable () async throws -> Void
    let sendText: @Sendable (String) async throws -> String
    var stickerPage: (@Sendable (String, Bool, String?) async throws -> WorkspaceStickerPage)? = nil
    var stickerImage: (@Sendable (String) async throws -> Data)? = nil
    var favoriteSticker: (@Sendable (String, Bool) async throws -> Void)? = nil
    var sendSticker: (@Sendable (String) async throws -> Void)? = nil

    var pollAvailable: (@Sendable () -> Bool)? = nil
    var sendPoll: (@Sendable (String, [String]) async throws -> String)? = nil
    var listWorkspaceCalls: (@Sendable () async throws -> [String])? = nil
    var createWorkspaceCall: (@Sendable (String) async throws -> String)? = nil
    var workspaceCallEnded: (@Sendable (String, String) async throws -> Bool)? = nil
    var joinWorkspaceCall: (@Sendable (String) async throws -> MobileWorkspaceCall)? = nil
    var requestKey: @Sendable (String) async throws -> Void = { _ in throw WorkspaceMessageActionFailure.unavailable }
    var keyCapabilities: @Sendable (String) async throws -> (Bool, Bool) = { _ in throw WorkspaceMessageActionFailure.unavailable }
    var respondKey: @Sendable (String, Bool) async throws -> Void = { _, _ in throw WorkspaceMessageActionFailure.unavailable }
    var protectedChat: WorkspaceProtectedChatSource? = nil
    var textDraft: WorkspaceTextDraftSource? = nil
    var reportVisibleRows: @Sendable ([String]?) -> Void = { _ in }
    var openFirstUnread: (@Sendable () async throws -> String?)? = nil
    var openMentionPosition: (@Sendable (String) async throws -> String?)? = nil
    var confirmFirstUnread: (@Sendable (UInt64) async throws -> Void)? = nil
    var cancelFirstUnread: (@Sendable (UInt64) async throws -> Void)? = nil
    var forward: WorkspaceForwardSource? = nil
    var openQuoteSource: (@Sendable (String, String?) async throws -> WorkspaceHistoryRow)? = nil
    var openQuotePosition: (@Sendable (String, String) async throws -> String?)? = nil
    var reactionParticipantName: @Sendable (String) async -> String? = { _ in nil }
    var setStar: @Sendable (String, Bool) async throws -> Void = { _, _ in throw WorkspaceMessageActionFailure.unavailable }
    var pollVoters: @Sendable (String, String, String, String?) async throws -> ([String], String?) = { _, _, _, _ in throw WorkspaceMessageActionFailure.unavailable }
    var votePoll: @Sendable (String, String, String, Bool) async throws -> Void = { _, _, _, _ in throw WorkspaceMessageActionFailure.unavailable }
    var toggleReaction: @Sendable (String, String) async throws -> Void = { _, _ in
        throw WorkspaceMessageActionFailure.unavailable
    }
    var startAttachmentUpload: WorkspaceAttachmentDraftModel.StartUpload? = nil
    var receivedAttachmentPreview: WorkspaceReceivedAttachmentPreviewSource? = nil
    var files: WorkspaceHistoryFilesSource? = nil
    var editText: @Sendable (String, String, String?, String) async throws -> Void = { _, _, _, _ in
        throw WorkspaceMessageActionFailure.unavailable
    }
    var copyLink: @Sendable (String) async throws -> String = { _ in
        throw WorkspaceMessageActionFailure.unavailable
    }
    var mentionPeople: (@Sendable () async throws -> [WorkspaceMentionPerson])? = nil
    var deleteMessage: @Sendable (String) async throws -> Void = { _ in
        throw WorkspaceMessageActionFailure.unavailable
    }
}

/// Ошибки действий, которые можно безопасно показать без данных сервера.
enum WorkspaceMessageActionFailure: Error, Equatable {
    case unavailable
    case stale
    case unconfirmed
    case failed
    case deleteForbidden
    case deleteUnconfirmed
    case deleteFailed

    var message: String {
        switch self {
        case .unavailable: workspaceLocalized("This action is unavailable for the message.")
        case .stale: workspaceLocalized("The message changed. Close editing and open it again.")
        case .unconfirmed: workspaceLocalized("The change couldn’t be confirmed. Check the message in the conversation.")
        case .failed: workspaceLocalized("Couldn’t update the message. Try again.")
        case .deleteForbidden: workspaceLocalized("You don’t have permission to delete this message.")
        case .deleteUnconfirmed: workspaceLocalized("Deletion couldn’t be confirmed. Check the conversation for an update.")
        case .deleteFailed: workspaceLocalized("Couldn’t delete the message. Open its menu to try again.")
        }
    }
}

/// Команды ключей принадлежат той же подписке истории.
struct WorkspaceProtectedChatSource: Sendable {
    let info: @Sendable () async throws -> MobileProtectedChatInfo
    let respond: @Sendable ([String], Bool) async throws -> [Bool]
    let rotate: @Sendable (String) async throws -> Void
    let remove: @Sendable (String) async throws -> Void
    let requestCurrent: @Sendable () async throws -> Void
}

/// Действие панели хранит идентификаторы, показанные пользователю.
enum WorkspaceProtectedChatAction: Equatable {
    case respond([String], grant: Bool)
    case rotate(String)
    case remove(String)
    case requestCurrent
}

/// Пользователь текущего проекта для подсказки редактора.
struct WorkspaceMentionPerson: Identifiable, Sendable {
    let id: String
    let name: String
    let email: String?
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
    private(set) var endedCallsOnJoin: Set<String> = []
    enum Command: Equatable {
        case loadOlder
        case retry
    }

    let composer: WorkspaceTextComposerModel
    let attachment: WorkspaceAttachmentDraftModel?

    private let route: WorkspaceHistoryRoute
    var routeForFiles: WorkspaceHistoryRoute { route }
    var supportsFiles: Bool {
        if case .directMention = route.conversation { return false }
        return true
    }
    private let source: WorkspaceHistorySource
    @ObservationIgnored private var currentObservation: UUID?
    var stickerSource: WorkspaceStickerSource? {
        guard status == .ready, !protectedAvailable, let subscription,
              let page = subscription.stickerPage, let image = subscription.stickerImage,
              let send = subscription.sendSticker, let favorite = subscription.favoriteSticker else { return nil }
        return WorkspaceStickerSource(route: route, page: page, image: image, favorite: favorite, send: send)
    }

    @ObservationIgnored private var subscription: WorkspaceHistorySubscription?

    private(set) var attempt = UUID()
    private(set) var command: Command?
    private(set) var status: WorkspaceHistorySnapshot.Status = .loading
    private(set) var older: WorkspaceHistorySnapshot.Older = .end
    private(set) var olderRevision: UInt64 = 0
    private var requestedOlderRevision: UInt64?
    var canRequestOlder: Bool { requestedOlderRevision != olderRevision }
    private(set) var receivedAttachmentPreview: WorkspaceReceivedAttachmentPreviewModel?
    private(set) var files: WorkspaceHistoryFilesSource?
    private(set) var rows: [WorkspaceHistoryRow] = [] {
        didSet { if rows != oldValue { rebuildHistory() } }
    }
    private(set) var displayHistory = WorkspaceHistoryRows()
    private(set) var displayRevision = 0
    private(set) var attachmentTargets: Set<WorkspaceReceivedAttachmentTarget> = []
    private var participantNames: [String: String] = [:]

    /// Возвращает имя автора из подтверждённого профиля текущего входа.
    func authorName(_ id: String) -> String? { participantNames[id] }
    private var participantRevision = 0
    private var participantTask: Task<Void, Never>?
    private var participantVisible: Set<String> = []
    private var authorRows: Set<String> = []
    private var quickReactions: [WorkspaceMessageReactionEmoji] = []
    private(set) var firstUnreadPosition: WorkspaceFirstUnreadPosition?
    private(set) var findingFirstUnread = false
    private(set) var firstUnreadMessage: WorkspaceUnreadNotice?
    /// Читает каталог только для доступного открытого разговора.
    func mentionPeople() async throws -> [WorkspaceMentionPerson] {
        guard status == .ready, !protectedAvailable, let load = subscription?.mentionPeople else {
            throw WorkspaceTextComposerFailure.unavailable
        }
        let people = try await load()
        guard status == .ready, !protectedAvailable else { throw WorkspaceTextComposerFailure.unavailable }
        return people
    }

    var supportsPoll: Bool { status == .ready && subscription?.pollAvailable?() == true }

    /// Отправляет опрос в текущую тему.
    func sendPoll(_ question: String, _ options: [String]) async throws {
        guard supportsPoll, let send = subscription?.sendPoll else { throw WorkspaceMessageActionFailure.unavailable }
        _ = try await send(question, options)
    }

    var supportsFirstUnread: Bool { subscription?.openFirstUnread != nil }
    private var replyTopic: String?
    private(set) var quoteJump: WorkspaceQuoteJump?
    private var quoteSourceRequest: UUID?
    private(set) var openedQuote: WorkspaceHistoryRow?
    private(set) var failedToOpenQuote = false
    private(set) var pendingActions: Set<WorkspaceMessageActions.Request> = []
    private(set) var editMode: WorkspaceMessageEditMode?
    private(set) var actionFailure: WorkspaceMessageActionFailure?
    private(set) var protectedAvailable = false
    private(set) var protectedInfo: MobileProtectedChatInfo?
    private(set) var protectedInfoFailed = false
    private var requestingKeys: Set<String> = [] {
        didSet {
            if requestingKeys != oldValue { rebuildDisplayHistory() }
        }
    }
    private(set) var protectedBusy = false
    private var protectedRevision = UUID()
    private(set) var protectedFailed = false
    @ObservationIgnored private var editUpdatedAt: String?

    /// Начинает с загрузки для указанного чата.
    var supportsWorkspaceCall: Bool {
        return status == .ready && subscription?.createWorkspaceCall != nil
    }

    /// Загружает доступные встречи открытого разговора.
    func listWorkspaceCalls() async throws -> [String] {
        guard status == .ready, let list = subscription?.listWorkspaceCalls else {
            throw WorkspaceMessageActionFailure.unavailable
        }
        return try await list()
    }

    /// Создаёт встречу и входит в подтверждённую комнату.
    func createWorkspaceCall(_ id: String) async throws -> MobileWorkspaceCall {
        guard supportsWorkspaceCall, let create = subscription?.createWorkspaceCall else {
            throw WorkspaceMessageActionFailure.unavailable
        }
        return try await joinWorkspaceCall(create(id))
    }

    /// Читает состояние карточки через текущую подписку истории.
    func workspaceCallEnded(_ id: String, topic: String) async throws -> Bool {
        guard let check = subscription?.workspaceCallEnded else { throw WorkspaceMessageActionFailure.unavailable }
        return try await check(id, topic)
    }

    /// Передаёт подтверждённый вход общему экрану звонка.
    func joinWorkspaceCall(_ id: String) async throws -> MobileWorkspaceCall {
        guard let join = subscription?.joinWorkspaceCall else { throw WorkspaceMessageActionFailure.unavailable }
        let observation = currentObservation
        do {
            return try await join(id)
        } catch MobileHistoryError.CallEnded {
            if currentObservation == observation {
                endedCallsOnJoin.insert(id)
            }
            throw MobileHistoryError.CallEnded
        }
    }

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
        participantTask?.cancel()
        participantTask = nil
        participantVisible = []
        authorRows = []
        participantNames = [:]
        currentObservation = observation
        endedCallsOnJoin = []
        closeQuoteSource()
        receivedAttachmentPreview?.setAccess(false)
        receivedAttachmentPreview = nil
        files = nil
        subscription?.close()
        subscription = nil
        protectedAvailable = false
        requestingKeys = []
        protectedInfo = nil
        protectedInfoFailed = false
        protectedBusy = false
        protectedFailed = false
        command = nil
        requestedOlderRevision = nil
        resetActions()
        status = .loading
        older = .end
        rows = []
        composer.updateAvailability(.checking)
        composer.bindDraftSource(nil)
        attachment?.updateAvailability(false)
        attachment?.remove()
        attachment?.bindUpload(nil)

        defer {
            if currentObservation == observation {
                currentObservation = nil
                receivedAttachmentPreview?.setAccess(false)
                receivedAttachmentPreview = nil
                files = nil
                subscription = nil
                command = nil
                resetActions()
                if status != .accessLost { composer.updateAvailability(.checking) }
                composer.bindDraftSource(nil)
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
            files = opened.files
            composer.bindDraftSource(opened.textDraft)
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
        closeQuoteSource()
        rows = []
        older = .end
        status = .failed
    }

    /// Передаёт только непрочитанные строки актуального снимка или отзывает отчёт.
    func reportVisibleRows(_ visible: Set<String>?) {
        guard let subscription, let observation = currentObservation, accepts(observation) else { return }
        guard let visible, status == .ready else {
            subscription.reportVisibleRows(nil)
            return
        }
        let ids = visible.compactMap { displayHistory.indices[$0] }.sorted().compactMap { index -> String? in
            let row = rows[index]
            return row.delivery == .confirmed && row.unread ? row.id : nil
        }
        subscription.reportVisibleRows(ids)
    }

    /// Передаёт видимые строки для загрузки участников независимо от отметки чтения.
    func reportReactionVisibility(_ visible: Set<String>?, authorRows: Set<String> = []) {
        guard let observation = currentObservation, accepts(observation) else { return }
        let ids = status == .ready ? (visible ?? []) : []
        let authors = status == .ready ? authorRows.intersection(ids) : []
        guard participantVisible != ids || self.authorRows != authors else { return }
        participantVisible = ids
        self.authorRows = authors
        participantTask?.cancel()
        participantTask = nil
        loadVisibleParticipants()
    }

    /// Загружает имена только для видимых полных групп, по одному запросу.
    private func loadVisibleParticipants() {
        guard status == .ready, participantTask == nil,
              let observation = currentObservation, let subscription else { return }
        let ids = Set(participantVisible.compactMap { displayHistory.indices[$0] }.flatMap { index in
            let row = rows[index]
            let author = authorRows.contains(row.id) ? row.authorID.map { [$0] } ?? [] : []
            return author + row.reactions.flatMap { reaction -> [String] in
                guard let users = reaction.users, (1...5).contains(users.count),
                      users.count == reaction.count, Set(users).count == users.count else { return [] }
                return users
            }
        }).filter { participantNames[$0] == nil }
        guard !ids.isEmpty else { return }
        let revision = participantRevision
        participantTask = Task {
            for id in ids {
                guard !Task.isCancelled, accepts(observation) else { return }
                let name = await subscription.reactionParticipantName(id)
                guard !Task.isCancelled, accepts(observation) else { return }
                if let name { participantNames[id] = name }
            }
            participantTask = nil
            if participantRevision != revision { loadVisibleParticipants() }
        }
    }

    /// Открывает проверенное ядром окно и сообщает, если непрочитанных нет.
    func openFirstUnread() async {
        await openPosition(messageID: nil)
    }

    /// Открывает целевое сообщение из списка упоминаний в текущем разговоре.
    func openMentionPosition(_ id: String) async {
        await openPosition(messageID: id)
    }

    /// Использует одинаковую публикацию позиции для обоих переходов.
    private func openPosition(messageID: String?) async {
        guard status == .ready, !findingFirstUnread, firstUnreadPosition == nil,
              let subscription,
              let observation = currentObservation, accepts(observation) else { return }
        findingFirstUnread = true
        firstUnreadMessage = nil
        defer { if currentObservation == observation { findingFirstUnread = false } }
        do {
            let id: String?
            if let messageID {
                id = try await subscription.openMentionPosition?(messageID)
            } else {
                id = try await subscription.openFirstUnread?()
            }
            if accepts(observation), id == nil {
                firstUnreadMessage = messageID == nil
                    ? .noneFound
                    : .mentionUnavailable
            }
        } catch {
            if accepts(observation) {
                firstUnreadMessage = messageID == nil
                    ? .failed
                    : .mentionUnavailable
            }
        }
    }

    /// Завершает переход в той же подписке, ожидая обработки команды ядром.
    func finishFirstUnread(_ position: WorkspaceFirstUnreadPosition, cancel: Bool) async -> Bool {
        guard let subscription, let observation = currentObservation, accepts(observation),
              firstUnreadPosition == position else { return false }
        do {
            guard let finish = cancel ? subscription.cancelFirstUnread : subscription.confirmFirstUnread else { return false }
            try await finish(position.token)
            return accepts(observation)
        } catch {
            if accepts(observation) {
                firstUnreadMessage = .failed
                // Закрытая подписка не оставляет блокировку отметки прочтения.
                subscription.close()
            }
            return false
        }
    }

    /// Закрывает сообщение о результате поиска.
    func dismissFirstUnreadMessage() { firstUnreadMessage = nil }

    /// Читает имена только для полного состава текущей реакции активной истории.
    /// Читает голосовавших из текущей истории.
    func pollVoters(_ row: String, _ question: String, _ option: String, _ marker: String?) async throws -> ([String], String?) {
        guard status == .ready, let subscription else { throw WorkspaceMessageActionFailure.unavailable }
        return try await subscription.pollVoters(row, question, option, marker)
    }

    /// Отправляет выбор только из текущего окна истории.
    func votePoll(_ row: String, _ question: String, _ option: String, _ selected: Bool) async throws {
        guard status == .ready, let subscription else { throw WorkspaceMessageActionFailure.unavailable }
        try await subscription.votePoll(row, question, option, selected)
    }

    func reactionNames(rowID: String, emojiID: String, publish: @MainActor (String, String) -> Void) async {
        guard let observation = currentObservation, accepts(observation), let subscription else { return }
        func currentUsers() -> [String]? {
            guard status == .ready, accepts(observation),
                  let row = rows.first(where: { $0.id == rowID }) else { return nil }
            return row.reactions.first(where: { $0.id == emojiID })?.completeUsers
        }
        guard let users = currentUsers() else { return }
        for id in users {
            guard !Task.isCancelled, currentUsers() == users else { return }
            let name: String?
            if let cached = participantNames[id] { name = cached }
            else { name = await subscription.reactionParticipantName(id) }
            guard !Task.isCancelled, currentUsers() == users else { return }
            if let name { publish(id, name) }
        }
    }

    /// Передаёт текст ядру через активную подписку на точный маршрут.
    func sendText(_ markdown: String) async throws -> String {
        guard let subscription, let observation = currentObservation, accepts(observation),
              composer.availability.canType else { throw WorkspaceTextComposerFailure.unavailable }
        return try await subscription.sendText(markdown)
    }

    /// Использует текущий статус подписки, чтобы старые строки не давали доступ к командам.
    func actions(for row: WorkspaceHistoryRow) -> WorkspaceMessageActions? {
        guard var actions = row.actions(in: route, enabled: status == .ready) else { return nil }
        actions.participantNames = participantNames
        if !quickReactions.isEmpty { actions.quickEmoji = Array(quickReactions.prefix(5)) }
        return actions
    }

    /// Проверяет, доступна ли панель ключей для текущей истории.
    func loadProtectedInfo() async {
        guard status == .ready, let source = subscription?.protectedChat,
              let observation = currentObservation, accepts(observation), !protectedBusy else { return }
        protectedRevision = UUID()
        let revision = protectedRevision
        protectedInfoFailed = false
        let info = try? await source.info()
        guard accepts(observation), status == .ready, !protectedBusy, revision == protectedRevision else { return }
        protectedInfo = info
        protectedInfoFailed = info == nil
    }

    /// Выполняет только действие, разрешённое последним снимком текущего входа.
    func performProtected(_ action: WorkspaceProtectedChatAction) async {
        guard status == .ready, let info = protectedInfo, let source = subscription?.protectedChat,
              let observation = currentObservation, accepts(observation), !protectedBusy else { return }
        switch action {
        case let .respond(ids, grant):
            guard !ids.isEmpty, ids.allSatisfy({ id in
                info.requests.contains { $0.id == id && (grant ? $0.canGrant : $0.canReject) }
            }) else { return }
        case let .rotate(id):
            guard info.canRotate, info.currentKeyId == id else { return }
        case let .remove(id):
            guard info.keys.contains(where: { $0.id == id }) else { return }
        case .requestCurrent:
            guard !info.keys.contains(where: { $0.current }) else { return }
        }
        protectedBusy = true
        protectedRevision = UUID()
        let revision = protectedRevision
        defer {
            if protectedRevision == revision { protectedBusy = false }
        }
        protectedFailed = false
        var failed = false
        do {
            switch action {
            case let .respond(ids, grant):
                let results = try await source.respond(ids, grant)
                failed = results.count != ids.count || results.contains(false)
            case let .rotate(id): try await source.rotate(id)
            case let .remove(id): try await source.remove(id)
            case .requestCurrent: try await source.requestCurrent()
            }
        } catch { failed = true }
        guard accepts(observation), status == .ready, revision == protectedRevision else { return }
        let refreshed = try? await source.info()
        guard accepts(observation), status == .ready, revision == protectedRevision else { return }
        if let refreshed { protectedInfo = refreshed }
        protectedFailed = failed || refreshed == nil
        protectedBusy = false
    }

    /// Закрывает сообщение панели после подтверждения пользователем.
    func dismissProtectedFailure() { protectedFailed = false }

    /// Возвращает подготовленные строки текущей истории.
    var displayRows: [WorkspaceHistoryRow] { displayHistory.rows }

    /// Обновляет индексы только при получении нового снимка.
    private func rebuildHistory() {
        attachmentTargets = Set(rows.flatMap { row in
            row.receivedAttachments.map {
                WorkspaceReceivedAttachmentTarget(route: route, messageID: row.id, referenceID: $0.id)
            }
        })
        rebuildDisplayHistory()
    }

    /// Связывает запросы и ответы с точным ключом и темой за один проход.
    private func rebuildDisplayHistory() {
        struct Key: Hashable {
            let key: String
            let topic: String
        }
        var requests: [Key: WorkspaceHistoryRow] = [:]
        var responses: [String: WorkspaceHistoryRow.Protection] = [:]
        for row in rows {
            if row.protection == .keyRequested, let key = row.protectionKeyID,
               let topic = row.protectionTopicID {
                requests[Key(key: key, topic: topic)] = row
            } else if (row.protection == .keyRejected || row.protection == .keyGranted),
                      let request = row.keyRequestID {
                responses[request] = row.protection
            }
        }
        let display = rows.map { row in
            guard row.protection == .locked else { return row }
            var result = row
            if requestingKeys.contains(row.id) {
                result.keyRequestState = .sending
            } else if let key = row.protectionKeyID, let topic = row.protectionTopicID,
                      let request = requests[Key(key: key, topic: topic)]?.keyRequestID {
                if responses[request] == .keyRejected {
                    result.keyRequestState = .rejected
                } else if responses[request] == nil {
                    result.keyRequestState = .requested
                }
            }
            return result
        }
        guard display != displayHistory.rows else { return }
        displayHistory = WorkspaceHistoryRows(display)
        displayRevision += 1
    }

    /// Запрашивает ключ только для строки текущего экрана.
    func requestKey(_ id: String) async {
        guard status == .ready, rows.contains(where: { $0.id == id && $0.protection == .locked }),
              let subscription, let observation = currentObservation, accepts(observation),
              !requestingKeys.contains(id),
              displayRows.contains(where: { $0.id == id && $0.keyRequestState != .requested }) else { return }
        requestingKeys.insert(id)
        defer { if currentObservation == observation { requestingKeys.remove(id) } }
        do { try await subscription.requestKey(id) }
        catch { if accepts(observation), status == .ready { actionFailure = .failed } }
    }

    /// Проверяет права на ответ через Core.
    func keyCapabilities(_ id: String) async -> (Bool, Bool) {
        guard status == .ready, rows.contains(where: { $0.id == id && $0.protection == .keyRequest }),
              let subscription, let observation = currentObservation, accepts(observation) else { return (false, false) }
        let capabilities = (try? await subscription.keyCapabilities(id)) ?? (false, false)
        guard accepts(observation), status == .ready,
              rows.contains(where: { $0.id == id && $0.protection == .keyRequest }) else { return (false, false) }
        return capabilities
    }

    /// Отправляет выбранное пользователем решение через Core.
    func respondKey(_ id: String, grant: Bool) async {
        guard status == .ready, rows.contains(where: { $0.id == id && $0.protection == .keyRequest }),
              let subscription else { return }
        do { try await subscription.respondKey(id, grant) }
        catch { actionFailure = .failed }
    }

    /// Предлагает пересылку для актуальной подтверждённой строки.
    func canForward(_ id: String) -> Bool {
        guard status == .ready, subscription?.forward != nil,
              let observation = currentObservation, accepts(observation) else { return false }
        guard let index = displayHistory.indices[id] else { return false }
        let row = rows[index]
        return row.delivery == .confirmed && row.protection == .plain && row.forwardable
    }

    /// Связывает лист с выбранными строками и операциями той же подписки.
    func forwardRequest(for ids: [String]) -> WorkspaceForwardRequest? {
        guard !ids.isEmpty, ids.allSatisfy(canForward), let forward = subscription?.forward else { return nil }
        return WorkspaceForwardRequest(messageIDs: ids, source: forward)
    }

    /// Меню доступно для подтверждённой строки точной темы обычного редактора.
    func canReply(to row: WorkspaceHistoryRow) -> Bool {
        guard status == .ready, composer.availability == .ready, let replyTopic,
              let observation = currentObservation, accepts(observation) else { return false }
        return row.delivery == .confirmed && row.protection == .plain && row.replyTopic == replyTopic && editMode == nil
            && !composer.isSubmitting && attachment?.hasPendingAttachment != true
    }

    /// Повторно проверяет строку из меню после возможной смены окна истории.
    func reply(to row: WorkspaceHistoryRow) {
        guard let current = rows.first(where: { $0.id == row.id }), canReply(to: current) else { return }
        if composer.replySource != nil {
            composer.addQuote(current.id)
        } else {
            composer.selectReply(current.id)
        }
    }

    /// Добавляет выделение только из актуального обычного сообщения.
    func replyFragment(to row: WorkspaceHistoryRow, fragment: String) {
        guard let current = rows.first(where: { $0.id == row.id }), canReply(to: current),
              !fragment.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              current.body.contains(fragment) else { return }
        composer.addQuote(current.id, fragment: fragment)
    }

    /// Берёт предпросмотр из самого свежего видимого снимка.
    var replyPreview: WorkspaceHistoryRow? {
        guard let replySource = composer.replySource, let replyTopic else { return nil }
        return rows.first { $0.id == replySource && $0.replyTopic == replyTopic && $0.delivery == .confirmed }
    }

    /// Открывает точный оригинал. Запоздавший ответ не меняет отключённый экран.
    func openQuoteSource(_ source: String, quotedID: String?) async {
        guard status == .ready, let open = subscription?.openQuoteSource,
              let observation = currentObservation, accepts(observation) else { return }
        let request = UUID()
        let liveOriginal = rows.first(where: { $0.id == source })
        quoteSourceRequest = request
        failedToOpenQuote = false
        do {
            let row = try await open(source, quotedID)
            guard accepts(observation), status == .ready, quoteSourceRequest == request,
                  row.id == source else { return }
            if liveOriginal != nil, !rows.contains(where: { $0.id == source && $0.body == row.body }) { return }
            // Прокручиваем только к проверенному оригиналу в той же теме видимого окна.
            if let quotedID,
               let quoted = rows.first(where: { $0.id == quotedID }),
               let original = rows.first(where: { $0.id == source && $0.body == row.body }),
               original.replyTopic != nil, original.replyTopic == quoted.replyTopic {
                quoteJump = WorkspaceQuoteJump(messageID: source)
                return
            }
            if let quotedID, let position = subscription?.openQuotePosition,
               firstUnreadPosition == nil {
                if let _ = try? await position(source, quotedID) {
                    guard accepts(observation), status == .ready, quoteSourceRequest == request else { return }
                    quoteJump = WorkspaceQuoteJump(messageID: source, shouldScroll: false)
                    return
                }
                guard accepts(observation), status == .ready, quoteSourceRequest == request else { return }
            }
            openedQuote = row
        } catch {
            if accepts(observation), status == .ready, quoteSourceRequest == request {
                failedToOpenQuote = true
            }
        }
    }

    /// Закрывает показ оригинала и отзывает незавершённый запрос.
    func closeQuoteSource() {
        quoteSourceRequest = nil
        quoteJump = nil
        openedQuote = nil
        failedToOpenQuote = false
    }

    /// Открывает только ссылку текущей истории, включая точный маршрут и сообщение.
    func openReceivedAttachment(_ attachment: WorkspaceReceivedAttachment, in row: WorkspaceHistoryRow) {
        receivedAttachmentPreview?.open(.init(route: route, messageID: row.id, referenceID: attachment.id))
    }

    /// Отбрасывает запоздавшую ссылку после смены снимка или маршрута.
    func copyLink(_ request: WorkspaceMessageActions.Request) async -> String? {
        guard request.action == .copyLink, request.target.route == route, status == .ready,
              let observation = currentObservation, accepts(observation), let subscription,
              let row = rows.first(where: { $0.id == request.target.messageID && $0.copyLink && $0.delivery == .confirmed }) else { return nil }
        guard let value = try? await subscription.copyLink(row.id),
              accepts(observation), status == .ready, rows.contains(row) else { return nil }
        return value
    }

    /// Повторно проверяет строку и отправляет команду по подписке этого экрана.
    func perform(_ request: WorkspaceMessageActions.Request) async {
        guard request.target.route == route, status == .ready,
              let observation = currentObservation, accepts(observation), let subscription,
              let row = rows.first(where: { $0.id == request.target.messageID }),
              let actions = actions(for: row) else { return }

        switch request.action {
        case let .star(value):
            guard actions.starred != nil, !pendingActions.contains(request) else { return }
            pendingActions.insert(request)
            defer { if accepts(observation) { pendingActions.remove(request) } }
            do {
                try await subscription.setStar(row.id, value)
            } catch {
                if accepts(observation) { actionFailure = .failed }
            }
        case .copyLink:
            return // Буфер меняет экран после проверки его видимости.
        case .delete:
            guard actions.deleteRequest == request, !pendingActions.contains(request) else { return }
            pendingActions.insert(request)
            actionFailure = nil
            defer {
                if accepts(observation) { pendingActions.remove(request) }
            }
            do {
                try await subscription.deleteMessage(row.id)
            } catch {
                if accepts(observation), status == .ready {
                    actionFailure = error as? WorkspaceMessageActionFailure ?? .deleteFailed
                }
            }
        case .edit:
            guard !pendingActions.contains(request),
                  let mode = WorkspaceMessageEditMode(actions: actions, route: route) else { return }
            actionFailure = nil
            editUpdatedAt = row.updatedAt
            editMode = mode
        case let .reaction(emojiID, _):
            let emoji = WorkspaceMessageReactionEmoji(serverID: emojiID)
            guard emoji.id == emojiID, actions.toggle(emoji) == request,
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
        guard canRequestOlder else { return }
        requestedOlderRevision = olderRevision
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
        protectedAvailable = status == .ready && update.protectedChat
        if !protectedAvailable {
            protectedRevision = UUID()
            requestingKeys = []
            protectedInfo = nil
            protectedInfoFailed = false
            protectedBusy = false
            protectedFailed = false
        }
        firstUnreadPosition = update.firstUnreadPosition
        let openedOriginalChanged = openedQuote.map { opened in
            rows.contains { $0.id == opened.id }
                && !update.rows.contains { $0.id == opened.id && $0.body == opened.body }
        } ?? false
        if status != .ready || replyTopic != update.replyTopic || openedOriginalChanged {
            closeQuoteSource()
        }
        replyTopic = update.replyTopic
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
            quickReactions = update.quickReactions
            participantRevision += 1
            loadVisibleParticipants()
            older = update.older
            olderRevision = update.olderRevision
        }
    }
}


/// Строки снимка и индексы для поиска без обхода истории при прокрутке.
struct WorkspaceHistoryRows {
    let rows: [WorkspaceHistoryRow]
    let indices: [String: Int]

    /// Строит индексы один раз при смене снимка.
    init(_ rows: [WorkspaceHistoryRow] = []) {
        self.rows = rows
        self.indices = Dictionary(rows.enumerated().map { ($0.element.id, $0.offset) }, uniquingKeysWith: { first, _ in first })
    }

    /// Находит строку по идентификатору в этом снимке.
    subscript(id: String) -> WorkspaceHistoryRow? {
        guard let index = indices[id] else { return nil }
        return rows[index]
    }
}

/// Одно подтверждённое перемещение к оригиналу цитаты.
struct WorkspaceQuoteJump: Equatable {
    let token = UUID() // Отличает повторное нажатие по той же цитате.
    let messageID: String // UUID оригинала в текущем окне.
    var shouldScroll = true // Загруженное окно уже имеет собственную позицию прокрутки.
}

/// Причина сообщения о переходе хранится без переведённого текста.
enum WorkspaceUnreadNotice {
    case noneFound, failed, mentionUnavailable

    /// Возвращает ключ подписи для языка профиля.
    var title: LocalizedStringResource {
        switch self {
        case .noneFound: "No unread messages"
        case .failed: "Couldn’t open unread messages"
        case .mentionUnavailable: "Mentioned message is unavailable"
        }
    }
}
