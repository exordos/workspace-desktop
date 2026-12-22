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

    @Environment(\.workspaceProfilePreferences) private var preferences
    @Environment(\.workspaceSelectChannel) private var selectChannel
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @GestureState private var folderDragging = false
    @State private var searchText = ""
    @FocusState private var searchFocused: Bool
    @State private var topicEditor: TopicEditor?
    @State private var updatingNotifications = false
    @State private var notificationFailure: MobileDirectChatError?
    @State private var activeChannelID: UUID?
    @State private var editor: FolderEditor?
    @State private var folderToDelete: WorkspaceFolderChannelFolder?
    @State private var confirmDelete = false
    @State private var removal: FolderRemoval?
    @State private var confirmRemoval = false
    @State private var command: FolderRequest?
    @State private var commandFailure: FolderRequest?
    @State private var showFailure = false
    @State private var failureMessage: LocalizedStringResource = ""

    var body: some View {
        VStack(spacing: 0) {
            if model.hasFolderList {
                searchField
                if preferences?.verticalFolders == true, !model.folders.isEmpty {
                    HStack(alignment: .top, spacing: 0) {
                        folderSelectorVertical
                            .frame(maxWidth: 112)
                        Divider()
                        catalogOrSearch
                    }
                } else {
                    if !model.folders.isEmpty { folderSelector }
                    catalogOrSearch
                }
            } else {
                initialCatalog()
                if model.status == .failed, let status = catalogStatus(isEmpty: true) {
                    WorkspaceScreenStatus(state: status)
                }
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .workspaceNavigationTitle("Messenger")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if model.canManageFolders || command != nil {
                ToolbarItem(placement: .topBarTrailing) {
                    if command != nil {
                        ProgressView().accessibilityLabel("Updating folders")
                    } else {
                        folderActions
                    }
                }
            }
        }
        .sheet(item: $editor) { selection in
            folderEditor(selection)
        }
        .alert("Delete folder?", isPresented: $confirmDelete, presenting: folderToDelete) { folder in
            Button("Delete folder", role: .destructive) {
                guard case let .folder(id) = folder.id else { return }
                submit(.delete(id: id.uuidString))
            }
        } message: { folder in
            Text("Delete “\(folder.title)”? Its chats will still be available in Messenger.")
        }
        .alert("Remove chat from folder?", isPresented: $confirmRemoval, presenting: removal) { removal in
            Button("Remove from folder", role: .destructive) {
                submit(.removeChat(folderId: removal.folderID, itemId: removal.itemID))
            }
        } message: { removal in
            Text("Remove “\(removal.chatTitle)” from “\(removal.folderTitle)”?")
        }
        .alert("Couldn’t change folder", isPresented: $showFailure) {
            if let commandFailure {
                Button("Try again") { command = commandFailure.retry() }
            }
            Button("OK", role: .cancel) {}
        } message: {
            WorkspaceLocalizedText(failureMessage)
        }
        .task(id: command?.id) {
            guard let command else { return }
            await run(command)
        }
        .onDisappear {
            searchText = ""
            searchFocused = false
            editor = nil
            command = nil
            commandFailure = nil
            confirmDelete = false
            confirmRemoval = false
            folderToDelete = nil
            removal = nil
            showFailure = false
        }
        .workspaceDirectChatSearch(scopeID: scopeID)
        .navigationDestination(for: WorkspaceFolderChannelRoute.self) { route in
            destination(route)
        }
    }

    /// Действия папки используют её подтверждённый тип из Core.
    private var folderActions: some View {
        Menu {
            Button("Create folder", systemImage: "folder.badge.plus") {
                editor = FolderEditor(id: UUID(), title: "", creating: true)
            }
            if let folder = model.activeFolder, folder.isCustom, case let .folder(id) = folder.id {
                Button("Rename folder", systemImage: "pencil") {
                    editor = FolderEditor(id: id, title: folder.title, creating: false)
                }
                Button("Delete folder", systemImage: "trash", role: .destructive) {
                    folderToDelete = folder
                    confirmDelete = true
                }
            }
        } label: {
            Label("Manage folders", systemImage: "folder")
        }
        .disabled(command != nil)
    }

    private func folderEditor(_ selection: FolderEditor) -> some View {
        WorkspaceFolderNameSheet(selection: selection) { title in
            let id = selection.id.uuidString
            let action: MobileFolderCommand = selection.creating
                ? .create(id: id, title: title)
                : .rename(id: id, title: title)
            editor = nil
            command = FolderRequest(scopeID: scopeID, action: action, editor: selection.withTitle(title))
        }
    }

    private func submit(_ action: MobileFolderCommand) {
        guard command == nil, model.canManageFolders else { return }
        command = FolderRequest(scopeID: scopeID, action: action)
    }

    /// Проверяет текущий экран перед отправкой и перед применением ответа.
    @MainActor
    private func run(_ request: FolderRequest) async {
        guard accepts(request) else { return }
        do {
            try await model.execute(request.action, scopeID: request.scopeID)
        } catch {
            guard accepts(request) else { return }
            commandFailure = nil
            switch error {
            case MobileFolderCommandError.StaleSession:
                break
            case MobileFolderCommandError.InvalidTitle:
                editor = request.editor
                editor?.invalidTitle = true
            case MobileFolderCommandError.NeedsRefresh:
                failureMessage = "The server may have applied the change. Check the refreshed folder list before trying again."
                showFailure = true
            case MobileFolderCommandError.Unavailable:
                failureMessage = "This action is no longer available."
                showFailure = true
            default:
                failureMessage = "The change failed. Try again."
                commandFailure = request
                showFailure = true
            }
        }
        if accepts(request) { command = nil }
    }

    @MainActor
    private func accepts(_ request: FolderRequest) -> Bool {
        command?.id == request.id && request.scopeID == scopeID && !Task.isCancelled
    }

    /// Ищет по текущему каталогу и другим папкам, сохраняя системный ввод.
    private var searchField: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                .accessibilityHidden(true)
            TextField("Search chats and topics", text: $searchText)
                .focused($searchFocused)
                .submitLabel(.search)
                .onSubmit { searchFocused = false }
                .font(WorkspaceType.messengerListTitle)
            if !searchText.isEmpty {
                Button {
                    searchText = ""
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                        .frame(minWidth: 44, minHeight: 44)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear search")
            }
        }
        .padding(.horizontal, 12)
        .frame(minHeight: 44)
        .background {
            RoundedRectangle(cornerRadius: 8)
                .fill(WorkspaceColors.Chat.rowFill)
                .padding(.vertical, 4)
        }
        .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
        .padding(.vertical, 8)
    }

    @ViewBuilder
    private var catalogOrSearch: some View {
        if searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            catalog
        } else {
            searchResults
        }
    }

    /// Горизонтальная лента сохраняет порядок папок и системную доступность кнопок.
    private var folderSelector: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal) {
                HStack(spacing: WorkspaceMetrics.Chat.rowSpacing) {
                    ForEach(model.folders) { folder in folderButton(folder).id(folder.id) }
                }
                .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
            }
            .scrollIndicators(.hidden)
            .onChange(of: model.activeFolderID) { _, id in
                proxy.scrollTo(id, anchor: .center)
            }
        }
        .overlay(alignment: .bottom) { Divider().allowsHitTesting(false) }
    }

    /// Вертикальный список удерживает выбранную папку в видимой области.
    private var folderSelectorVertical: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(model.folders) { folder in folderButton(folder).id(folder.id) }
                }
            }
            .onChange(of: model.activeFolderID) { _, id in
                proxy.scrollTo(id)
            }
        }
    }

    /// Выбирает соседнюю папку после горизонтального свайпа по каталогу.
    private func moveFolder(translation: CGSize) {
        guard abs(translation.width) > 45,
              abs(translation.width) > abs(translation.height) * 1.5,
              let index = model.folders.firstIndex(where: { $0.id == model.activeFolderID })
        else { return }
        let next = index + (translation.width < 0 ? 1 : -1)
        guard model.folders.indices.contains(next) else { return }
        model.selectFolder(model.folders[next].id)
    }

    private func folderButton(_ folder: WorkspaceFolderChannelFolder) -> some View {
        let selected = folder.id == model.activeFolderID
        return Button {
            model.selectFolder(folder.id)
        } label: {
            HStack(spacing: 6) {
                Text(verbatim: folder.title)
                    .lineLimit(preferences?.verticalFolders == true ? 2 : 1)
                WorkspaceFolderChannelUnreadBadge(count: folder.unreadCount)
            }
            .font(WorkspaceType.messengerListTitle)
            .padding(.horizontal, WorkspaceMetrics.Chat.rowPadding)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
            .overlay(alignment: .bottom) {
                if selected {
                    Capsule()
                        .fill(preferences?.accent ?? WorkspaceColors.primaryText)
                        .frame(height: 1)
                }
            }
        }
        .buttonStyle(.plain)
        .foregroundStyle(selected ? WorkspaceColors.primaryText : WorkspaceColors.secondaryText)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityValue(unreadAccessibilityValue(folder.unreadCount))
    }

    /// Переставляет только каналы одной группы закрепления, сохраняя места личных чатов.
    private func displayedRows(_ folder: WorkspaceFolderChannelFolder) -> [WorkspaceFolderChannelRow] {
        guard preferences?.unreadFirst == true else { return folder.rows }
        var groups = Dictionary(grouping: folder.rows.filter {
            if case .channel = $0 { return true }
            return false
        }) { folder.items[$0.id]?.pinned == true }
        for (pinned, channels) in groups {
            let unread = channels.filter {
                if case let .channel(channel) = $0 { return (channel.unreadCount ?? 0) > 0 }
                return false
            }
            let unreadIDs = Set(unread.map(\.id))
            groups[pinned] = Array((unread + channels.filter { !unreadIDs.contains($0.id) }).reversed())
        }
        return folder.rows.map { row in
            guard case .channel = row else { return row }
            return groups[folder.items[row.id]?.pinned == true]?.popLast() ?? row
        }
    }

    private var catalog: some View {
        GeometryReader { geometry in
            ScrollView {
                if let folder = model.activeFolder, !folder.rows.isEmpty {
                    let rows = displayedRows(folder)
                    LazyVStack(spacing: 0) {
                        ForEach(rows) { row in
                            catalogRow(row, in: folder)
                                .disabled(folderDragging)
                                .contextMenu { rowActions(row, in: folder) }
                            if row.id != rows.last?.id { listDivider }
                        }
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
            .refreshable { await model.refresh() }
            .simultaneousGesture(
                DragGesture(minimumDistance: 15)
                    .updating($folderDragging) { value, dragging, _ in
                        // После выбора горизонтали удерживаем блокировку до конца жеста.
                        if abs(value.translation.width) > abs(value.translation.height) * 1.5 {
                            dragging = true
                        }
                    }
                    .onEnded { value in
                        moveFolder(translation: value.translation)
                    }
            )
        }
    }

    /// Поиск показывает совпадения каталога, не меняя выбранную папку и состояние каналов.
    private var searchResults: some View {
        let current = model.activeFolder
        let all = model.folders.first { $0.id == .allChats }
        let results = workspaceCatalogSearchSections(current: current, all: all, query: searchText)
        let inside = results.inside
        let outside = results.outside
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if current?.id != .allChats && !inside.isEmpty {
                    Text("This folder").font(WorkspaceType.caption)
                }
                if let current {
                    ForEach(inside) { row in searchRow(row, in: current) }
                }
                if !outside.isEmpty, let all {
                    Text("Other folders").font(WorkspaceType.caption)
                    ForEach(outside) { row in searchRow(row, in: all) }
                }
                if inside.isEmpty && outside.isEmpty {
                    WorkspaceScreenStatus(state: .empty(title: workspaceLocalized("No results"), message: nil))
                }
            }
            .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
        }
    }

    /// При совпадении темы ссылка сразу открывает её историю в текущей сессии.
    @ViewBuilder
    private func searchRow(_ row: WorkspaceFolderChannelRow, in folder: WorkspaceFolderChannelFolder) -> some View {
        catalogRow(row, in: folder)
        if case let .channel(channel) = row {
            ForEach(channel.topics.filter { mobileCatalogMatches(query: searchText, text: $0.title) }) { topic in
                NavigationLink(value: WorkspaceFolderChannelRoute.topic(streamID: channel.id, topicID: topic.id)) {
                    WorkspaceTopicRow(title: topic.title, preview: topic.preview, author: topic.author,
                                      time: topic.lastMessageAt?.formatted(.dateTime.hour().minute().locale(WorkspaceLocalization.shared.locale)),
                                      unreadCount: topic.unreadCount, isSelected: false, accentColor: WorkspaceColors.Chat.topicAccent(topic.color))
                }
                .buttonStyle(.plain)
                .accessibilityValue(unreadAccessibilityValue(topic.unreadCount))
                .padding(.leading, 24)
            }
        }
    }

    @ViewBuilder
    private func rowActions(_ row: WorkspaceFolderChannelRow, in folder: WorkspaceFolderChannelFolder) -> some View {
        if model.canManageFolders, command == nil {
            if let item = folder.items[row.id] {
                if folder.allowsPin {
                    Button {
                        submit(.setPinned(folderId: folder.id.uuid.uuidString, itemId: item.id, pinned: !item.pinned))
                    } label: {
                        if item.pinned {
                            Label("Unpin from folder", systemImage: "pin.slash")
                        } else {
                            Label("Pin in folder", systemImage: "pin")
                        }
                    }
                }
                if folder.isCustom {
                    Button("Remove from folder", systemImage: "folder.badge.minus", role: .destructive) {
                        removal = FolderRemoval(
                            folderID: folder.id.uuid.uuidString,
                            folderTitle: folder.title,
                            itemID: item.id,
                            chatTitle: row.title
                        )
                        confirmRemoval = true
                    }
                }
            }

            let targets = model.availableFolders(for: row.id)
            if !targets.isEmpty {
                Menu("Add to folder", systemImage: "folder.badge.plus") {
                    ForEach(targets) { target in
                        Button {
                            submit(.addChat(folderId: target.id.uuid.uuidString, streamId: row.streamID))
                        } label: {
                            Text(verbatim: target.title)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func catalogRow(_ row: WorkspaceFolderChannelRow, in folder: WorkspaceFolderChannelFolder) -> some View {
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
                unreadCount: unreadCount,
                pinned: folder.items[row.id]?.pinned == true,
                userID: chat.peerID
            )
        case let .channel(channel):
            rowLink(
                to: WorkspaceFolderChannelRoute.channel(channel.id),
                title: channel.title,
                preview: channel.preview,
                author: channel.author,
                time: channel.lastMessageAt,
                symbol: "number",
                unreadCount: channel.unreadCount,
                pinned: folder.items[row.id]?.pinned == true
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
                    .toolbar(.hidden, for: .tabBar)
            } else {
                unavailable
            }
        }
    }

    private func notificationTitle(_ mode: MobileTopicNotificationMode) -> String {
        switch mode {
        case .default: workspaceLocalized("Use channel setting")
        case .mute: workspaceLocalized("Mute")
        case .unmute: workspaceLocalized("Unmute")
        case .follow: workspaceLocalized("Follow")
        }
    }

    private func channelTopics(_ channel: WorkspaceFolderChannelChannel) -> some View {
        let topics = preferences?.unreadFirst == true
            ? channel.topics.filter { ($0.unreadCount ?? 0) > 0 } + channel.topics.filter { ($0.unreadCount ?? 0) == 0 }
            : channel.topics
        return GeometryReader { geometry in
            HStack(alignment: .top, spacing: 0) {
                if let folder = model.activeFolder, !folder.rows.isEmpty, selectChannel != nil {
                    conversationRail(folder, selectedChannelID: channel.id)
                    Divider()
                }
                ScrollView {
                if topics.isEmpty {
                    WorkspaceScreenStatus(state: .empty(title: workspaceLocalized("No topics yet"), message: nil))
                        .frame(minHeight: geometry.size.height)
                } else {
                    LazyVStack(spacing: 0) {
                        ForEach(topics) { topic in
                            NavigationLink(value: WorkspaceFolderChannelRoute.topic(streamID: channel.id, topicID: topic.id)) {
                                WorkspaceTopicRow(title: topic.title, preview: topic.preview, author: topic.author, time: topic.lastMessageAt?.formatted(.dateTime.hour().minute().locale(WorkspaceLocalization.shared.locale)), unreadCount: topic.unreadCount, isSelected: false, accentColor: WorkspaceColors.Chat.topicAccent(topic.color))
                            }
                            .buttonStyle(.plain)
                            .accessibilityValue(unreadAccessibilityValue(topic.unreadCount))
                            .contextMenu {
                                if !topic.notificationChoices.isEmpty {
                                    Menu("Notifications") {
                                        ForEach(topic.notificationChoices, id: \.self) { mode in
                                            Button {
                                                Task {
                                                    guard !updatingNotifications else { return }
                                                    updatingNotifications = true
                                                    defer { updatingNotifications = false }
                                                    do { try await model.setTopicNotifications(streamID: channel.id, topicID: topic.id, mode: mode) }
                                                    catch {
                                                        guard !Task.isCancelled, activeChannelID == channel.id else { return }
                                                        let failure = error as? MobileDirectChatError ?? .Rejected
                                                        if failure != .StaleSession { notificationFailure = failure }
                                                    }
                                                }
                                            } label: {
                                                if topic.notificationMode == mode { Label(notificationTitle(mode), systemImage: "checkmark") }
                                                else { Text(notificationTitle(mode)) }
                                            }
                                        }
                                    }.disabled(updatingNotifications)
                                }
                                if model.canRenameTopic {
                                    Button("Rename", systemImage: "pencil") {
                                        topicEditor = TopicEditor(streamID: channel.id, topicID: topic.id, name: topic.title)
                                    }
                                }
                            }
                            if topic.id != topics.last?.id { listDivider }
                        }
                        if model.canCreateTopic {
                            Button("Create topic", systemImage: "plus") {
                                topicEditor = TopicEditor(streamID: channel.id)
                            }
                            .frame(maxWidth: .infinity, minHeight: 44)
                        }
                    }
                    .padding(.horizontal, 8)
                }
                }
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .navigationTitle(Text(verbatim: channel.title))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Create topic", systemImage: "plus") {
                    topicEditor = TopicEditor(streamID: channel.id)
                }.disabled(!model.canCreateTopic)
            }
        }
        .onAppear { activeChannelID = channel.id }
        .onDisappear {
            if activeChannelID == channel.id {
                activeChannelID = nil
                notificationFailure = nil
            }
        }
        .alert("Couldn’t update notifications", isPresented: Binding(
            get: { notificationFailure != nil },
            set: { if !$0 { notificationFailure = nil } }
        )) {
            Button("OK", role: .cancel) {}
        } message: {
            if notificationFailure == .Unavailable {
                Text("Try again.")
            } else {
                Text("This action is no longer available.")
            }
        }
        .sheet(item: $topicEditor) { editor in
            WorkspaceTopicNameSheet(editor: editor, model: model)
        }
    }

    private var listDivider: some View {
        Divider().padding(.horizontal, 8)
    }

    private func conversationRail(_ folder: WorkspaceFolderChannelFolder, selectedChannelID: UUID) -> some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(displayedRows(folder)) { row in
                        Group {
                            switch row {
                            case let .chat(chat, unreadCount):
                                NavigationLink(value: WorkspaceChatDestination(route: .init(scopeID: scopeID, chatID: chat.id), title: chat.title)) {
                                    railItem(title: chat.title, symbol: "person.fill", unreadCount: unreadCount, selected: false, userID: chat.peerID)
                                }
                                .buttonStyle(.plain)
                            case let .channel(channel):
                                Button { selectChannel?(channel.id) } label: {
                                    railItem(title: channel.title, symbol: "number", unreadCount: channel.unreadCount, selected: channel.id == selectedChannelID)
                                }
                                .buttonStyle(.plain)
                            }
                        }
                        .id(row.id)
                    }
                }
            }
            .scrollIndicators(.hidden)
            .frame(width: 74)
            .onAppear { proxy.scrollTo(WorkspaceFolderChannelRow.ID.channel(selectedChannelID), anchor: .center) }
        }
    }

    private func railItem(title: String, symbol: String, unreadCount: UInt64?, selected: Bool, userID: String? = nil) -> some View {
        avatar(title: title, symbol: symbol, userID: userID)
            .frame(width: 40, height: 40)
            .overlay(alignment: .bottomTrailing) {
                if !dynamicTypeSize.isAccessibilitySize {
                    WorkspaceFolderChannelUnreadBadge(count: unreadCount)
                        .offset(x: 8, y: 4)
                }
            }
            .frame(width: 62, height: 64)
            .background(selected ? WorkspaceColors.Chat.rowFill : Color.clear, in: RoundedRectangle(cornerRadius: 8))
            .accessibilityLabel(Text(verbatim: title))
            .accessibilityValue(unreadAccessibilityValue(unreadCount))
            .accessibilityAddTraits(selected ? .isSelected : [])
    }

    @ViewBuilder
    private func avatar(title: String, symbol: String, userID: String? = nil) -> some View {
        if symbol == "person.fill" {
            WorkspaceCatalogAvatar(title: title, userID: userID)
        } else {
            Circle()
                .fill(WorkspaceColors.Chat.rowFill)
                .overlay {
                    Image(systemName: symbol)
                        .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                }
        }
    }

    private func rowLink<Destination: Hashable>(
        to route: Destination,
        title: String,
        preview: String?,
        author: String? = nil,
        time: Date?,
        symbol: String,
        unreadCount: UInt64?,
        pinned: Bool = false,
        userID: String? = nil
    ) -> some View {
        NavigationLink(value: route) {
            WorkspaceStreamRow(
                title: title,
                preview: preview,
                author: author,
                time: time?.formatted(.dateTime.hour().minute().locale(WorkspaceLocalization.shared.locale)),
                unreadCount: unreadCount,
                isPinned: pinned
            ) {
                avatar(title: title, symbol: symbol, userID: userID)
            }
        }
        .buttonStyle(.plain)
        .accessibilityValue(unreadAccessibilityValue(unreadCount))
    }

    private func catalogStatus(isEmpty: Bool) -> WorkspaceScreenStatus.State? {
        switch model.status {
        case .loading:
            .loading(title: workspaceLocalized("Refreshing folders"))
        case .ready:
            isEmpty ? .empty(title: workspaceLocalized("No chats in this folder"), message: nil) : nil
        case .failed:
            .error(
                title: workspaceLocalized("Couldn’t load folders"),
                message: nil,
                retryTitle: workspaceLocalized("Try again"),
                retry: model.retry
            )
        }
    }

    private var unavailable: some View {
        WorkspaceScreenStatus(state: .empty(title: workspaceLocalized("Conversation unavailable"), message: nil))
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

/// Подтверждение удаления связи хранит точную папку, даже если список обновился.
private struct FolderRemoval {
    let folderID: String
    let folderTitle: String
    let itemID: String
    let chatTitle: String
}

/// Черновик редактора. UUID новой папки переживает повтор команды.
struct FolderEditor: Identifiable {
    let id: UUID
    let title: String
    let creating: Bool
    var invalidTitle = false

    func withTitle(_ title: String) -> Self {
        Self(id: id, title: title, creating: creating)
    }
}

/// Запрос, привязанный к экземпляру экрана и поколению сессии.
private struct FolderRequest: Identifiable {
    let id = UUID()
    let scopeID: WorkspaceSignedInScope.ID
    let action: MobileFolderCommand
    var editor: FolderEditor? = nil

    func retry() -> Self {
        Self(scopeID: scopeID, action: action, editor: editor)
    }
}

struct WorkspaceFolderNameSheet: View {
    @Environment(\.dismiss) private var dismiss
    @State private var title: String
    let selection: FolderEditor
    let save: (String) -> Void

    init(selection: FolderEditor, save: @escaping (String) -> Void) {
        self.selection = selection
        self.save = save
        _title = State(initialValue: selection.title)
    }

    var body: some View {
        NavigationStack {
            Form {
                TextField("Folder name", text: $title)
                if selection.invalidTitle {
                    Text("Enter a folder name from 1 to 64 characters.")
                        .foregroundStyle(WorkspaceColors.error)
                }
            }
            .navigationTitle(selection.creating ? Text("Create folder") : Text("Rename folder"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(selection.creating ? "Create" : "Save") { save(title) }
                        .disabled(title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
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

/// Одна форма сохраняет UUID при повторе запроса.
private struct TopicEditor: Identifiable {
    let id = UUID()
    let streamID: UUID
    var topicID: UUID? = nil
    var name: String = ""
}

/// Форма создания остаётся открытой при ошибке и повторяет тот же UUID.
private struct WorkspaceTopicNameSheet: View {
    @Environment(\.dismiss) private var dismiss
    let editor: TopicEditor
    let model: WorkspaceFolderChannelModel
    @State private var name = ""
    @State private var request: UUID?
    @State private var failure: MobileDirectChatError?

    init(editor: TopicEditor, model: WorkspaceFolderChannelModel) {
        self.editor = editor
        self.model = model
        _name = State(initialValue: editor.name)
    }

    var body: some View {
        NavigationStack {
            Form {
                TextField("Topic name", text: $name).disabled(request != nil)
                if let failure {
                    Text(failure == .Unavailable ? "Couldn’t save topic. Try again." : "Couldn’t save topic. Check the name or your permissions.")
                        .foregroundStyle(WorkspaceColors.error)
                }
            }
            .navigationTitle(editor.topicID == nil ? "Create topic" : "Rename topic")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button(failure == .Unavailable ? "Try again" : (editor.topicID == nil ? "Create" : "Save")) {
                        failure = nil
                        request = UUID()
                    }.disabled(request != nil || failure != nil && failure != .Unavailable || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .onChange(of: name) { _, _ in failure = nil }
            .task(id: request) {
                guard let request else { return }
                let submittedName = name
                do {
                    if let topicID = editor.topicID {
                        try await model.renameTopic(streamID: editor.streamID, topicID: topicID, name: submittedName)
                    } else {
                        try await model.createTopic(streamID: editor.streamID, name: submittedName)
                    }
                    guard !Task.isCancelled, self.request == request else { return }
                    dismiss()
                } catch {
                    guard !Task.isCancelled, self.request == request else { return }
                    self.request = nil
                    let failure = error as? MobileDirectChatError ?? .Rejected
                    if failure == .StaleSession { dismiss() }
                    else { self.failure = failure }
                }
            }
        }
    }
}
