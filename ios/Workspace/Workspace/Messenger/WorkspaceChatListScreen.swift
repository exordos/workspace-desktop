import SwiftUI

/// Ссылка хранит адрес истории и название строки для системной панели.
struct WorkspaceChatDestination: Hashable {
    let route: WorkspaceHistoryRoute
    let title: String

    /// Создаёт общий экран истории для выбора из каталога или поиска сотрудника.
    func historyScreen(source: (WorkspaceHistoryRoute) -> WorkspaceHistorySource) -> some View {
        WorkspaceHistoryScreen(route: route, title: title, source: source(route))
            .toolbar(.hidden, for: .tabBar)
    }
}

/// Экран каталога создаёт новое состояние при смене владельца или сессии.
struct WorkspaceChatListScreen: View {
    let scopeID: WorkspaceSignedInScope.ID
    let source: WorkspaceChatListSource
    let historySource: (WorkspaceHistoryRoute) -> WorkspaceHistorySource
    var registersHistory = true

    var body: some View {
        let catalog = WorkspaceChatListContent(scopeID: scopeID, source: source)
        Group {
            if registersHistory {
                catalog
                    .workspaceDirectHistory(scopeID: scopeID, source: historySource)
                    .workspaceDirectChatSearch(scopeID: scopeID)
            } else {
                catalog
            }
        }
            .id(scopeID)
            .navigationTitle("Messenger")
            .navigationBarTitleDisplayMode(.inline)
    }
}

extension View {
    /// Регистрирует общее назначение личного чата для обоих вариантов каталога.
    func workspaceDirectHistory(
        scopeID: WorkspaceSignedInScope.ID,
        source: @escaping (WorkspaceHistoryRoute) -> WorkspaceHistorySource
    ) -> some View {
        navigationDestination(for: WorkspaceChatDestination.self) { destination in
            if destination.route.scopeID == scopeID {
                destination.historyScreen(source: source)
            }
        }
    }
}

/// Список и состояние загрузки используют общие компоненты Workspace.
private struct WorkspaceChatListContent: View {
    @State private var model: WorkspaceChatListModel
    let scopeID: WorkspaceSignedInScope.ID

    /// Создаёт модель на время жизни экрана одного владельца.
    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceChatListSource) {
        _model = State(initialValue: WorkspaceChatListModel(scopeID: scopeID, source: source))
        self.scopeID = scopeID
    }

    var body: some View {
        let attempt = model.attempt
        GeometryReader { geometry in
            ScrollView {
                if model.rows.isEmpty {
                    if let status {
                        WorkspaceScreenStatus(state: status)
                            .frame(minHeight: geometry.size.height)
                    }
                } else {
                    LazyVStack(spacing: 0) {
                        ForEach(model.rows) { row in
                            chatRow(row)
                        }
                        if let status {
                            WorkspaceScreenStatus(state: status)
                        }
                    }
                    .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
                }
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .task(id: attempt) { await model.observe(attempt: attempt) }
    }

    /// Показывает ошибку или загрузку также рядом с сохранёнными строками.
    private var status: WorkspaceScreenStatus.State? {
        switch model.status {
        case .loading:
            .loading(title: String(localized: "Loading chats"))
        case .failed:
            .error(
                title: String(localized: "Couldn’t load chats"),
                message: nil,
                retryTitle: String(localized: "Try again"),
                retry: model.retry
            )
        case .ready:
            model.rows.isEmpty ? .empty(title: String(localized: "No chats yet"), message: nil) : nil
        }
    }

    /// Открывает историю выбранной строки в системном стеке вкладки.
    private func chatRow(_ row: WorkspaceChatListRow) -> some View {
        NavigationLink(value: WorkspaceChatDestination(
            route: .init(scopeID: scopeID, chatID: row.id),
            title: row.title
        )) {
            WorkspaceChatRow(
                title: row.title,
                preview: row.preview,
                time: row.lastMessageAt?.formatted(.dateTime.hour().minute())
            ) {
                Circle()
                    .fill(WorkspaceColors.Chat.rowFill)
                    .overlay {
                        Image(systemName: "person.fill")
                            .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                    }
            }
        }
        .workspaceChatRowStyle()
    }
}
