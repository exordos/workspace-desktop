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
    private let scope: WorkspaceSignedInScope
    private let topicLinkID: UUID?
    private let takeTopicLink: (UUID) -> WorkspaceFolderChannelTopicSelection?
    private let sections: [WorkspaceSignedInSection]
    private let sectionRoot: (WorkspaceSignedInSection) -> SectionRoot

    /// Передаёт оболочке корни доступных разделов. Стек и его путь создаёт оболочка.
    init(
        scope: WorkspaceSignedInScope,
        sections: [WorkspaceSignedInSection],
        topicLinkID: UUID? = nil,
        takeTopicLink: @escaping (UUID) -> WorkspaceFolderChannelTopicSelection? = { _ in nil },
        @ViewBuilder sectionRoot: @escaping (WorkspaceSignedInSection) -> SectionRoot
    ) {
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
            topicLinkID: topicLinkID,
            takeTopicLink: takeTopicLink,
            sectionRoot: sectionRoot
        )
        .id(scope.id)
    }
}

/// Хранит пути вкладок рядом с системной навигацией, которая их использует.
private struct WorkspaceSignedInTabs<SectionRoot: View>: View {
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
        topicLinkID: UUID?,
        takeTopicLink: @escaping (UUID) -> WorkspaceFolderChannelTopicSelection?,
        sectionRoot: @escaping (WorkspaceSignedInSection) -> SectionRoot
    ) {
        self.scopeID = scopeID
        self.topicLinkID = topicLinkID
        self.takeTopicLink = takeTopicLink
        self.sections = sections
        self.sectionRoot = sectionRoot
        _navigation = State(initialValue: .init(scopeID: scopeID, sections: sections))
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
                    Label(section.title, systemImage: section.systemImage)
                }
                .tag(Optional(section))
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

/// Показывает выбранный проект и доступное действие выхода.
struct WorkspaceProjectSummary: View {
    @Environment(\.workspaceProfileSource) private var profileSource
    let scope: WorkspaceSignedInScope
    var onSignOut: (() -> Void)?
    var onShowAccounts: (() -> Void)?

    /// Отображает данные активной сессии в навигации раздела.
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 4) {
                Text(scope.projectName)
                    .font(.headline)
                Text(scope.id.owner.server)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            .padding(WorkspaceMetrics.Auth.horizontalInset)
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .navigationTitle(Text("Current project"))
        .toolbar {
            if let onShowAccounts {
                ToolbarItem(placement: .topBarLeading) {
                    Button(action: onShowAccounts) {
                        Label("Organizations", systemImage: "building.2")
                    }
                }
            }
            if let profileSource, profileSource.scope == scope.id {
                ToolbarItem(placement: .topBarTrailing) {
                    NavigationLink {
                        WorkspaceProfileScreen(source: profileSource, streamID: nil)
                    } label: {
                        Label("My profile", systemImage: "person.crop.circle")
                    }
                }
            }
            if let onSignOut {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Sign out", action: onSignOut)
                }
            }
        }
    }
}
