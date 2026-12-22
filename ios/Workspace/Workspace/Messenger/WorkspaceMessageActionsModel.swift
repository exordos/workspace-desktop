import Foundation

/// Адрес подтверждённого сообщения в текущем поколении сессии.
struct WorkspaceMessageActionTarget: Hashable, Sendable {
    let route: WorkspaceHistoryRoute
    let messageID: String
}

/// Эмодзи с идентификатором из ядра, независимым от видимого символа.
struct WorkspaceMessageReactionEmoji: Identifiable, Equatable, Sendable {
    let id: String
    let glyph: String
    private let fallbackName: String

    /// Сохраняет идентификатор и исходную подпись для поиска.
    init(id: String, glyph: String, name: String) {
        self.id = id
        self.glyph = glyph
        self.fallbackName = name
    }

    /// Переводит частые реакции при чтении, даже если меню открыли до смены языка.
    var name: String {
        switch id {
        case "heart": workspaceLocalized("Heart")
        case "thumbs_up": workspaceLocalized("Thumbs up")
        case "grin": workspaceLocalized("Beaming face")
        case "ok_hand": workspaceLocalized("OK hand")
        case "cry": workspaceLocalized("Crying")
        default: fallbackName
        }
    }
}

extension WorkspaceMessageReactionEmoji {
    /// Быстрые реакции идут в порядке и с символами из макета меню.
    static let quick: [Self] = [
        .init(id: "heart", glyph: "❤️", name: workspaceLocalized("Heart")),
        .init(id: "thumbs_up", glyph: "👍", name: workspaceLocalized("Thumbs up")),
        .init(id: "grin", glyph: "😁", name: workspaceLocalized("Beaming face")),
        .init(id: "ok_hand", glyph: "👌", name: workspaceLocalized("OK hand")),
        .init(id: "cry", glyph: "😢", name: workspaceLocalized("Crying"))
    ]

    /// Общий каталог содержит только поддерживаемые Core реакции.
    static let catalog: [Self] = mobileReactionCatalog().map {
        .init(id: $0.id, glyph: $0.glyph, name: $0.id.replacingOccurrences(of: "_", with: " "))
    }
    private static let catalogIDs = Set(catalog.map(\.id))

    /// Сопоставляет серверный идентификатор с общим каталогом Core.
    init(serverID: String) {
        let emoji = mobileReactionEmoji(value: serverID)
        self = .init(id: emoji.id, glyph: emoji.glyph, name: emoji.id.replacingOccurrences(of: "_", with: " "))
    }

    /// Проверяет, что новый выбор принадлежит общему каталогу.
    static func supports(_ id: String) -> Bool { catalogIDs.contains(id) }
}

/// Счётчик и отметка собственной реакции из снимка ядра.
struct WorkspaceMessageReaction: Identifiable, Equatable, Sendable {
    let emoji: WorkspaceMessageReactionEmoji
    let count: Int
    let isOwn: Bool
    var users: [String]? = nil

    var id: String { emoji.id }

    /// Возвращает полный список UUID, если данные согласованы со счётчиком.
    var completeUsers: [String]? {
        guard let users, !users.isEmpty, users.count == count,
              Set(users).count == users.count else { return nil }
        return users
    }

    var accessibilityValue: String {
        if isOwn {
            workspaceLocalized("Reactions: \(count). You reacted.")
        } else {
            workspaceLocalized("Reactions: \(count).")
        }
    }
}

/// Действия над сообщением, доступность которых подтверждена ядром.
struct WorkspaceMessageActions: Equatable, Sendable {
    enum Action: Hashable, Sendable {
        case reaction(emojiID: String, add: Bool)
        case edit
        case delete
        case star(Bool)
        case copyLink
    }

    /// Ключ содержит маршрут и сообщение, чтобы запрос не блокировал другую строку.
    struct Request: Hashable, Sendable {
        let target: WorkspaceMessageActionTarget
        let action: Action
    }

    let target: WorkspaceMessageActionTarget
    let reactions: [WorkspaceMessageReaction]
    var participantNames: [String: String] = [:]
    var quickEmoji: [WorkspaceMessageReactionEmoji]
    let allowsReactions: Bool
    let editableText: String?
    var canDelete = false
    var canCopyLink = false
    var starred: Bool? = nil

    /// Определяет действие по подтверждённой реакции текущего пользователя.
    func toggle(_ emoji: WorkspaceMessageReactionEmoji) -> Request? {
        guard allowsReactions,
              reactions.contains(where: { $0.id == emoji.id }) ||
              quickEmoji.contains(where: { $0.id == emoji.id }) ||
              WorkspaceMessageReactionEmoji.supports(emoji.id) else { return nil }
        let isOwn = reactions.contains { $0.id == emoji.id && $0.isOwn }
        return Request(target: target, action: .reaction(emojiID: emoji.id, add: !isOwn))
    }

    /// Блокирует обе операции над тем же эмодзи, пока выполняется одна из них.
    func isReactionPending(_ emojiID: String, in pending: Set<Request>) -> Bool {
        pending.contains(Request(target: target, action: .reaction(emojiID: emojiID, add: true))) ||
        pending.contains(Request(target: target, action: .reaction(emojiID: emojiID, add: false)))
    }

    var editRequest: Request? {
        editableText.map { _ in Request(target: target, action: .edit) }
    }

    var deleteRequest: Request? {
        canDelete ? Request(target: target, action: .delete) : nil
    }
}

/// Состояние редактирования поверх отдельного черновика отправки.
struct WorkspaceMessageEditMode: Equatable, Sendable {
    let target: WorkspaceMessageActionTarget
    let originalText: String
    private(set) var text: String
    private(set) var revision = UUID()

    init?(actions: WorkspaceMessageActions, route: WorkspaceHistoryRoute) {
        guard actions.target.route == route, let text = actions.editableText else { return nil }
        target = actions.target
        originalText = text
        self.text = text
    }

    var canSave: Bool {
        text != originalText && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Меняет ревизию, чтобы запоздавший ответ не сбросил более свежий текст.
    mutating func updateText(_ text: String) {
        guard self.text != text else { return }
        self.text = text
        revision = UUID()
    }
}
