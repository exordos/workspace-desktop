import SwiftUI

/// Раздел оболочки. Клиент передаёт только разделы с доступным экраном.
enum WorkspaceSignedInSection: Hashable {
    case profile
    case messenger
    case calendar
    case mail

    /// Название вкладки для подписи и VoiceOver.
    var title: LocalizedStringKey {
        switch self {
        case .profile: "My profile"
        case .messenger: "Messenger"
        case .calendar: "Calendar"
        case .mail: "Mail"
        }
    }

    /// Системная иконка вкладки.
    var systemImage: String {
        switch self {
        case .profile: "person.crop.circle.fill"
        case .messenger: "bubble.left"
        case .calendar: "calendar"
        case .mail: "envelope"
        }
    }
}

/// Состояние вкладок в пределах одного владельца и поколения сессии.
struct WorkspaceSignedInNavigation {
    private let scopeID: WorkspaceSignedInScope.ID
    private(set) var sections: [WorkspaceSignedInSection]
    private(set) var selection: WorkspaceSignedInSection?
    private var paths: [WorkspaceSignedInSection: NavigationPath] = [:]

    /// Начинает с первой доступной вкладки и пустых маршрутов.
    init(scopeID: WorkspaceSignedInScope.ID, sections: [WorkspaceSignedInSection]) {
        self.scopeID = scopeID
        self.sections = sections
        selection = sections.first
    }

    /// Возвращает состояние для экрана, который сейчас имеет право отображаться.
    func scoped(to scopeID: WorkspaceSignedInScope.ID, sections: [WorkspaceSignedInSection]) -> Self {
        guard self.scopeID == scopeID else {
            return Self(scopeID: scopeID, sections: sections)
        }
        guard self.sections != sections else { return self }

        var navigation = self
        navigation.sections = sections
        navigation.paths = paths.filter { sections.contains($0.key) }
        if let selection, sections.contains(selection) {
            return navigation
        }
        navigation.selection = sections.first
        return navigation
    }

    /// Выбирает доступную вкладку и сохраняет маршруты остальных вкладок.
    mutating func select(_ section: WorkspaceSignedInSection) {
        guard sections.contains(section), selection != section else { return }
        selection = section
    }

    /// Открывает проверенную тему во вкладке Messenger. Системный Back вернёт к списку тем.
    mutating func openTopic(_ topic: WorkspaceFolderChannelTopicSelection) {
        guard topic.scopeID == scopeID, sections.contains(.messenger) else { return }
        var path = NavigationPath()
        path.append(WorkspaceFolderChannelRoute.channel(topic.streamID))
        path.append(WorkspaceFolderChannelRoute.topic(streamID: topic.streamID, topicID: topic.topicID))
        paths[.messenger] = path
        select(.messenger)
    }

    /// Возвращает путь для системного NavigationStack.
    func path(for section: WorkspaceSignedInSection) -> NavigationPath {
        paths[section] ?? NavigationPath()
    }

    /// Принимает переходы и системный Back только для доступного раздела.
    mutating func setPath(_ path: NavigationPath, for section: WorkspaceSignedInSection) {
        guard sections.contains(section) else { return }
        paths[section] = path
    }
}

/// Хранит только последнюю ссылку в рамках выбранного входа или запуска приложения.
struct WorkspaceTopicLinkInbox {
    enum Session {
        case restoring
        case scoped(WorkspaceSignedInScope.ID)
        case unavailable
    }

    private struct Request {
        let id = UUID()
        let url: URL
        var scopeID: WorkspaceSignedInScope.ID?
    }

    private var pending: Request?

    /// Оставляет последнее нажатие для выбранного входа.
    mutating func receive(_ url: URL, in session: Session) {
        pending = Request(url: url, scopeID: nil)
        update(session)
    }

    /// Привязывает ссылку холодного запуска к первому входу или очищает её при смене входа.
    mutating func update(_ session: Session) {
        guard let request = pending else { return }
        switch session {
        case let .scoped(scopeID) where request.scopeID == nil:
            pending?.scopeID = scopeID
        case let .scoped(scopeID) where request.scopeID == scopeID:
            break
        case .restoring where request.scopeID == nil:
            break
        default:
            pending = nil
        }
    }

    /// Возвращает ключ только для оболочки текущего входа.
    func requestID(for scopeID: WorkspaceSignedInScope.ID) -> UUID? {
        guard pending?.scopeID == scopeID else { return nil }
        return pending?.id
    }

    /// Ждёт готовый каталог и разрешает ровно одну попытку для актуального запроса.
    @MainActor
    mutating func take(
        _ id: UUID,
        scopeID: WorkspaceSignedInScope.ID,
        folders: WorkspaceFolderChannelModel,
        resolve: (URL) -> MobileWorkspaceTopicLink?
    ) -> WorkspaceFolderChannelTopicSelection? {
        guard let request = pending, request.id == id, request.scopeID == scopeID,
              folders.status != .loading else { return nil }
        pending = nil
        guard folders.status == .ready,
              let target = resolve(request.url),
              let streamID = UUID(uuidString: target.streamId),
              let topicID = UUID(uuidString: target.topicId),
              let selection = folders.topicSelection(streamID: streamID, topicID: topicID),
              selection.scopeID == scopeID else { return nil }
        return selection
    }
}
