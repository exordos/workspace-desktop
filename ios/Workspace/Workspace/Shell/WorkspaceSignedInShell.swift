import SwiftUI

/// Доступность вкладки для наблюдений истории в сохранённых стеках.
private struct WorkspaceHistoryTabActiveKey: EnvironmentKey {
    static let defaultValue = true
}

extension EnvironmentValues {
    var workspaceHistoryTabActive: Bool {
        get { self[WorkspaceHistoryTabActiveKey.self] }
        set { self[WorkspaceHistoryTabActiveKey.self] = newValue }
    }
}

/// Переключение канала заменяет текущий маршрут в стеке мессенджера.
private struct WorkspaceSelectChannelKey: EnvironmentKey {
    static let defaultValue: ((UUID) -> Void)? = nil
}

extension EnvironmentValues {
    var workspaceSelectChannel: ((UUID) -> Void)? {
        get { self[WorkspaceSelectChannelKey.self] }
        set { self[WorkspaceSelectChannelKey.self] = newValue }
    }
}

/// Показывает доступные экраны в системной нижней навигации.
struct WorkspaceSignedInShell<SectionRoot: View>: View {
    private let initialSection: WorkspaceSignedInSection?
    private let avatar: UIImage?
    private let scope: WorkspaceSignedInScope
    private let topicLinkID: UUID?
    private let takeTopicLink: (UUID) -> WorkspaceFolderChannelTopicSelection?
    private let sections: [WorkspaceSignedInSection]
    private let sectionRoot: (WorkspaceSignedInSection) -> SectionRoot

    /// Передаёт оболочке корни доступных разделов. Стек и его путь создаёт оболочка.
    init(
        scope: WorkspaceSignedInScope,
        sections: [WorkspaceSignedInSection],
        avatar: UIImage? = nil,
        initialSection: WorkspaceSignedInSection? = nil,
        topicLinkID: UUID? = nil,
        takeTopicLink: @escaping (UUID) -> WorkspaceFolderChannelTopicSelection? = { _ in nil },
        @ViewBuilder sectionRoot: @escaping (WorkspaceSignedInSection) -> SectionRoot
    ) {
        self.initialSection = initialSection
        self.avatar = avatar
        self.scope = scope
        self.topicLinkID = topicLinkID
        self.takeTopicLink = takeTopicLink
        self.sections = sections
        self.sectionRoot = sectionRoot
    }

    /// Новый ключ убирает также локальное состояние экранов предыдущей сессии.
    var body: some View {
        WorkspaceSignedInTabs(
            scopeID: scope.id,
            sections: sections,
            avatar: avatar,
            initialSection: initialSection,
            topicLinkID: topicLinkID,
            takeTopicLink: takeTopicLink,
            sectionRoot: sectionRoot
        )
        .id(scope.id)
    }
}

/// Хранит пути вкладок рядом с системной навигацией, которая их использует.
private struct WorkspaceSignedInTabs<SectionRoot: View>: View {
    private let avatar: UIImage?
    private let scopeID: WorkspaceSignedInScope.ID
    private let topicLinkID: UUID?
    private let takeTopicLink: (UUID) -> WorkspaceFolderChannelTopicSelection?
    private let sections: [WorkspaceSignedInSection]
    private let sectionRoot: (WorkspaceSignedInSection) -> SectionRoot
    @State private var navigation: WorkspaceSignedInNavigation

    /// Создаёт начальное состояние для текущей сессии.
    init(
        scopeID: WorkspaceSignedInScope.ID,
        sections: [WorkspaceSignedInSection],
        avatar: UIImage?,
        initialSection: WorkspaceSignedInSection?,
        topicLinkID: UUID?,
        takeTopicLink: @escaping (UUID) -> WorkspaceFolderChannelTopicSelection?,
        sectionRoot: @escaping (WorkspaceSignedInSection) -> SectionRoot
    ) {
        self.avatar = avatar
        self.scopeID = scopeID
        self.topicLinkID = topicLinkID
        self.takeTopicLink = takeTopicLink
        self.sections = sections
        self.sectionRoot = sectionRoot
        var initial = WorkspaceSignedInNavigation(scopeID: scopeID, sections: sections)
        if let initialSection { initial.select(initialSection) }
        _navigation = State(initialValue: initial)
    }

    /// Синхронизирует пути с доступными корнями и рисует одну вкладку на раздел.
    var body: some View {
        TabView(selection: selection) {
            ForEach(sections, id: \.self) { section in
                NavigationStack(path: path(for: section)) {
                    sectionRoot(section)
                }
                .environment(\.workspaceHistoryTabActive, currentNavigation.selection == section)
                .environment(\.workspaceSelectChannel, section == .messenger ? selectChannel : nil)
                .tabItem {
                    Label {
                        Text(section.title)
                    } icon: {
                        if section == .profile, let avatar, let icon = WorkspaceProfileAvatar.tabIcon(avatar) {
                            icon
                        } else {
                            Image(systemName: section.systemImage)
                        }
                    }
                }
                .tag(Optional(section))
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            if currentNavigation.selection != .messenger {
                WorkspaceSharingStrip()
            }
        }
        .onChange(of: sections) {
            navigation = currentNavigation
        }
        .onChange(of: topicLinkID, initial: true) { _, id in
            guard let id, let topic = takeTopicLink(id) else { return }
            var updated = currentNavigation
            updated.openTopic(topic)
            navigation = updated
        }
    }

    /// В колонке выбранный канал занимает единственную позицию над каталогом.
    private func selectChannel(_ id: UUID) {
        var path = NavigationPath()
        path.append(WorkspaceFolderChannelRoute.channel(id))
        var updated = currentNavigation
        updated.setPath(path, for: .messenger)
        navigation = updated
    }

    /// Применяет доступность сразу, в том числе в кадре до вызова onChange.
    private var currentNavigation: WorkspaceSignedInNavigation {
        navigation.scoped(to: scopeID, sections: sections)
    }

    /// Связывает выбор системной вкладки с сохранённым состоянием.
    private var selection: Binding<WorkspaceSignedInSection?> {
        Binding {
            currentNavigation.selection
        } set: { section in
            guard let section else { return }
            var updated = currentNavigation
            updated.select(section)
            navigation = updated
        }
    }

    /// Каждый стек меняет только собственный путь.
    private func path(for section: WorkspaceSignedInSection) -> Binding<NavigationPath> {
        Binding {
            currentNavigation.path(for: section)
        } set: { path in
            var updated = currentNavigation
            updated.setPath(path, for: section)
            navigation = updated
        }
    }
}
