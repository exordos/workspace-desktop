import SwiftUI

/// Ключи маршрута каталога для ручного выбора и входящих ссылок.
enum WorkspaceFolderChannelRoute: Hashable {
    case channel(UUID)
    case topic(streamID: UUID, topicID: UUID)
}

/// Каталог в системном стеке вкладки. Историю создаёт вызывающая оболочка.
struct WorkspaceFolderChannelScreen<InitialCatalog: View, TopicDestination: View>: View {
    let scopeID: WorkspaceSignedInScope.ID
    let model: WorkspaceFolderChannelModel
    let initialCatalog: () -> InitialCatalog
    let topicDestination: (WorkspaceFolderChannelTopicSelection) -> TopicDestination

    var body: some View {
        VStack(spacing: 0) {
            if model.hasFolderList {
                if !model.folders.isEmpty {
                    folderSelector
                }
                catalog
            } else {
                initialCatalog()
                if model.status == .failed, let status = catalogStatus(isEmpty: true) {
                    WorkspaceScreenStatus(state: status)
                }
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .navigationTitle("Messenger")
        .navigationBarTitleDisplayMode(.inline)
        .navigationDestination(for: WorkspaceFolderChannelRoute.self) { route in
            destination(route)
        }
    }

    /// Горизонтальная лента сохраняет порядок папок и системную доступность кнопок.
    private var folderSelector: some View {
        ScrollView(.horizontal) {
            HStack(spacing: WorkspaceMetrics.Chat.rowSpacing) {
                ForEach(model.folders) { folder in
                    let selected = folder.id == model.activeFolderID
                    Button {
                        model.selectFolder(folder.id)
                    } label: {
                        HStack(spacing: 6) {
                            Text(verbatim: folder.title)
                            WorkspaceFolderChannelUnreadBadge(count: folder.unreadCount)
                        }
                        .font(WorkspaceType.label)
                        .padding(.horizontal, WorkspaceMetrics.Chat.rowPadding)
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                        .overlay(alignment: .bottom) {
                            if selected {
                                Capsule()
                                    .fill(WorkspaceColors.Chat.accent)
                                    .frame(height: 2)
                            }
                        }
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(selected ? WorkspaceColors.primaryText : WorkspaceColors.secondaryText)
                    .accessibilityAddTraits(selected ? .isSelected : [])
                    .accessibilityValue(unreadAccessibilityValue(folder.unreadCount))
                }
            }
            .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
        }
        .scrollIndicators(.hidden)
        .overlay(alignment: .bottom) { Divider().allowsHitTesting(false) }
    }

    private var catalog: some View {
        GeometryReader { geometry in
            ScrollView {
                if let folder = model.activeFolder, !folder.rows.isEmpty {
                    LazyVStack(spacing: 0) {
                        ForEach(folder.rows, content: catalogRow)
                        if let status = catalogStatus(isEmpty: false) {
                            WorkspaceScreenStatus(state: status)
                        }
                    }
                    .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
                } else if let status = catalogStatus(isEmpty: true) {
                    WorkspaceScreenStatus(state: status)
                        .frame(minHeight: geometry.size.height)
                }
            }
        }
    }

    @ViewBuilder
    private func catalogRow(_ row: WorkspaceFolderChannelRow) -> some View {
        switch row {
        case let .chat(chat, unreadCount):
            rowLink(
                to: WorkspaceChatDestination(
                    route: .init(scopeID: scopeID, chatID: chat.id),
                    title: chat.title
                ),
                title: chat.title,
                preview: chat.preview,
                time: chat.lastMessageAt,
                symbol: "person.fill",
                unreadCount: unreadCount
            )
        case let .channel(channel):
            rowLink(
                to: WorkspaceFolderChannelRoute.channel(channel.id),
                title: channel.title,
                preview: channel.preview,
                time: channel.lastMessageAt,
                symbol: "number",
                unreadCount: channel.unreadCount
            )
        }
    }

    @ViewBuilder
    private func destination(_ route: WorkspaceFolderChannelRoute) -> some View {
        switch route {
        case let .channel(streamID):
            if let channel = model.channel(id: streamID) {
                channelTopics(channel)
            } else {
                unavailable
            }
        case let .topic(streamID, topicID):
            if let selection = model.topicSelection(streamID: streamID, topicID: topicID) {
                topicDestination(selection)
            } else {
                unavailable
            }
        }
    }

    private func channelTopics(_ channel: WorkspaceFolderChannelChannel) -> some View {
        GeometryReader { geometry in
            ScrollView {
                if channel.topics.isEmpty {
                    WorkspaceScreenStatus(state: .empty(title: String(localized: "No topics yet"), message: nil))
                        .frame(minHeight: geometry.size.height)
                } else {
                    LazyVStack(spacing: 0) {
                        ForEach(channel.topics) { topic in
                            rowLink(
                                to: WorkspaceFolderChannelRoute.topic(streamID: channel.id, topicID: topic.id),
                                title: topic.title,
                                preview: topic.preview,
                                time: topic.lastMessageAt,
                                symbol: "text.bubble",
                                unreadCount: topic.unreadCount
                            )
                        }
                    }
                    .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
                }
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .navigationTitle(Text(verbatim: channel.title))
        .navigationBarTitleDisplayMode(.inline)
    }

    private func rowLink<Destination: Hashable>(
        to route: Destination,
        title: String,
        preview: String?,
        time: Date?,
        symbol: String,
        unreadCount: UInt64?
    ) -> some View {
        NavigationLink(value: route) {
            HStack(spacing: WorkspaceMetrics.Chat.rowSpacing) {
                WorkspaceChatRow(
                    title: title,
                    preview: preview,
                    time: time?.formatted(.dateTime.hour().minute())
                ) {
                    Circle()
                        .fill(WorkspaceColors.Chat.rowFill)
                        .overlay {
                            Image(systemName: symbol)
                                .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                        }
                }
                WorkspaceFolderChannelUnreadBadge(count: unreadCount)
            }
        }
        .workspaceChatRowStyle()
        .accessibilityValue(unreadAccessibilityValue(unreadCount))
    }

    private func catalogStatus(isEmpty: Bool) -> WorkspaceScreenStatus.State? {
        switch model.status {
        case .loading:
            .loading(title: String(localized: "Refreshing folders"))
        case .ready:
            isEmpty ? .empty(title: String(localized: "No chats in this folder"), message: nil) : nil
        case .failed:
            .error(
                title: String(localized: "Couldn’t load folders"),
                message: nil,
                retryTitle: String(localized: "Try again"),
                retry: model.retry
            )
        }
    }

    private var unavailable: some View {
        WorkspaceScreenStatus(state: .empty(title: String(localized: "Conversation unavailable"), message: nil))
            .frame(maxHeight: .infinity)
            .background { WorkspaceColors.background.ignoresSafeArea() }
    }

    private func unreadAccessibilityValue(_ count: UInt64?) -> Text {
        if let count, count > 0 {
            Text("Unread: \(count)")
        } else {
            Text(verbatim: "")
        }
    }
}

/// Каталог остаётся подписанным, пока системный стек показывает канал или тему.
struct WorkspaceFolderChannelObservation: ViewModifier {
    let model: WorkspaceFolderChannelModel

    func body(content: Content) -> some View {
        let attempt = model.attempt
        content.task(id: attempt) { await model.observe(attempt: attempt) }
    }
}

private struct WorkspaceFolderChannelUnreadBadge: View {
    let count: UInt64?

    var body: some View {
        if let count, count > 0 {
            Text(count, format: .number)
                .font(WorkspaceType.caption.monospacedDigit())
                .foregroundStyle(WorkspaceColors.primaryText)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(WorkspaceColors.error.opacity(0.25), in: Capsule())
                .accessibilityHidden(true)
        }
    }
}
