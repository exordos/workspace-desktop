import Observation
import SwiftUI
import UIKit

/// Назначение системного стека мессенджера с отдельной историей для каждого маршрута.
struct WorkspaceHistoryScreen: View {
    @Environment(\.workspaceProfileSource) private var profileSource
    @Environment(\.workspaceDirectChatSource) private var channelSource
    @State private var showingChannel = false
    @State private var showingContact = false

    let route: WorkspaceHistoryRoute
    let title: String
    let source: WorkspaceHistorySource
    var mentionID: String? = nil
    var channelTitle: String? = nil
    var topicColor: UInt32? = nil

    var body: some View {
        WorkspaceHistoryContent(route: route, source: source, mentionID: mentionID, channelTitle: channelTitle, topicTitle: title, topicColor: topicColor)
            .id(route)
            .safeAreaInset(edge: .top, spacing: 0) { WorkspaceActiveCallStrip() }
            .navigationTitle(channelTitle == nil ? Text(verbatim: title) : Text(""))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if let channelSource, channelSource.scopeID == route.scopeID,
                   case .topic = route.conversation {
                    ToolbarItem(placement: .primaryAction) {
                        Button { showingChannel = true } label: { Label("Channel details", systemImage: "info.circle") }
                    }
                }
                if let profileSource, profileSource.scope == route.scopeID, directStreamID != nil {
                    ToolbarItem(placement: .principal) {
                        Button { showingContact = true } label: {
                            Text(verbatim: title)
                                .font(WorkspaceType.messengerListTitle)
                                .foregroundStyle(WorkspaceColors.primaryText)
                                .lineLimit(1)
                        }
                        .accessibilityHint("Opens the contact profile")
                    }
                }
            }
            .sheet(isPresented: $showingChannel) {
                if let channelSource, channelSource.scopeID == route.scopeID,
                   case let .topic(streamID, topicID) = route.conversation {
                    WorkspaceChannelDetailsScreen(source: channelSource, channel: .init(
                        id: streamID.uuidString, name: channelTitle ?? "", archived: false, topicID: topicID.uuidString
                    ))
                }
            }
            .sheet(isPresented: $showingContact) {
                if let profileSource, profileSource.scope == route.scopeID, let directStreamID {
                    NavigationStack {
                        WorkspaceProfileScreen(source: profileSource, streamID: directStreamID) { showingContact = false }
                            .toolbar {
                                ToolbarItem(placement: .cancellationAction) {
                                    Button("Close") { showingContact = false }
                                }
                            }
                    }
                }
            }
    }

    /// Берёт идентификатор лички из проверяемого маршрута истории.
    private var directStreamID: String? {
        switch route.conversation {
        case let .direct(id), let .directMention(id, _): id.rawValue
        case .topic: nil
        }
    }
}

/// Состояние экрана и его задачи живут, пока открыт выбранный чат.
private struct WorkspaceHistoryContent: View {
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.workspaceHistoryTabActive) private var activeTab
    @State private var model: WorkspaceHistoryModel
    let mentionID: String?
    let channelTitle: String?
    let topicTitle: String
    let topicColor: UInt32?
    @State private var compactTopicHeader = false
    @State private var openedMention = false
    @State private var requestingMention = false
    @State private var selectedMessages: Set<String>? = nil
    @State private var batchDelete: [WorkspaceMessageActions.Request] = []
    @State private var deletingSelection = false
    @State private var selectionFailed = false
    @State private var showingWorkspaceCalls = false
    @State private var workspaceCalls: [String] = []
    @State private var workspaceCallsFailed = false
    @State private var workspaceCallsLoading = false
    @State private var workspaceAttempt = UUID().uuidString
    @State private var appeared = false
    @State private var clipboardActive = false
    @State private var clipboardEpoch = UUID()
    @State private var visibility = WorkspaceHistoryVisibility()
    @State private var inlineMediaCache = WorkspaceInlineMediaCache()
    @State private var forwardRequest: WorkspaceForwardRequest?
    @State private var deleteConfirmation: WorkspaceMessageActions.Request?
    @State private var messageMenu: WorkspaceMessageMenuSelection?
    @State private var fragmentRow: WorkspaceHistoryRow?
    @State private var forwardingFragment = false
    @State private var pendingFragmentForward: (id: String, body: String, fragment: String)?
    @State private var reactionPickerActions: WorkspaceMessageActions?
    @State private var showingReactionPicker = false
    @State private var showingFiles = false
    @State private var showingProtectedKeys = false
    @State private var keyRequestID: String?
    @State private var keyCanGrant = false
    @State private var keyCanReject = false
    @State private var positionTask: Task<Void, Never>?
    @State private var positioning = false
    @State private var viewportRevision = UUID()
    @State private var displayedHistory: WorkspaceHistoryRows?
    @State private var scrollMoving = false

    /// Ссылки текущего снимка определяют срок хранения миниатюр.
    private var mediaTargets: Set<WorkspaceReceivedAttachmentTarget> {
        guard model.receivedAttachmentPreview?.hasAccess == true else { return [] }
        return model.attachmentTargets
    }

    /// Создаёт новое состояние при смене владельца, поколения или чата.
    init(
        route: WorkspaceHistoryRoute, source: WorkspaceHistorySource,
        mentionID: String?, channelTitle: String?, topicTitle: String, topicColor: UInt32?
    ) {
        self.mentionID = mentionID
        self.channelTitle = channelTitle
        self.topicTitle = topicTitle
        self.topicColor = topicColor
        _model = State(initialValue: WorkspaceHistoryModel(route: route, source: source))
    }

    var body: some View {
        let attempt = model.attempt
        let command = model.command

        timelineWithActions
        .environment(\.workspaceInlineMediaCache, inlineMediaCache)
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didReceiveMemoryWarningNotification)) { _ in
            inlineMediaCache.memoryWarning()
        }
        .onChange(of: mediaTargets, initial: true) { _, targets in
            if appeared && activeTab && scenePhase == .active { inlineMediaCache.synchronize(targets) }
        }
        .onAppear { appeared = true; if activeTab && scenePhase == .active { inlineMediaCache.synchronize(mediaTargets) } }
        .onDisappear {
            scrollMoving = false
            displayedHistory = nil
            model.closeQuoteSource()
            showingFiles = false
            showingProtectedKeys = false
            forwardRequest = nil
            pendingFragmentForward = nil
            fragmentRow = nil
            clearSelection()
            deleteConfirmation = nil
            messageMenu = nil
            reactionPickerActions = nil
            showingReactionPicker = false
            appeared = false
            inlineMediaCache.clear()
            clipboardActive = false
            clipboardEpoch = UUID()
            visibility.clear()
            model.reportVisibleRows(nil)
            model.reportReactionVisibility(nil)
        }
        .onChange(of: appeared && activeTab && scenePhase == .active, initial: true) { _, active in
            clipboardActive = active
            clipboardEpoch = UUID()
            if active { inlineMediaCache.synchronize(mediaTargets) }
            if !active {
                inlineMediaCache.clear()
                scrollMoving = false
                displayedHistory = nil
                pendingFragmentForward = nil
                fragmentRow = nil
                forwardRequest = nil
                model.closeQuoteSource()
                model.composer.clearProtectedInput()
                keyRequestID = nil
                showingFiles = false
                showingProtectedKeys = false
                messageMenu = nil
                clearSelection()
            }
        }
        .onChange(of: model.protectedAvailable) { _, available in
            if !available { showingProtectedKeys = false }
        }
        .onChange(of: model.status) { _, status in
            if status != .ready {
                displayedHistory = nil
                showingFiles = false
                showingProtectedKeys = false
                messageMenu = nil
                clearSelection()
            }
        }
        .onChange(of: model.displayRevision, initial: true) { _, _ in publishRowsIfPossible() }
        .onChange(of: model.firstUnreadPosition) { _, position in
            if position != nil { publishRowsIfPossible() }
            positionFirstUnread(position)
        }
        .background {
            WorkspaceHistoryVisibilityObserver(
                visibility: visibility, model: model, history: timelineHistory,
                active: visibilityActive,
                deleteRequest: deleteConfirmation,
                canConfirmDelete: canConfirmDelete,
                closeDelete: { deleteConfirmation = nil }
            )
        }
        .task(id: attempt) { await model.observe(attempt: attempt) }
        .task(id: model.status) {
            guard model.status == .ready, let mentionID, !openedMention else { return }
            openedMention = true
            requestingMention = true
            await model.openMentionPosition(mentionID)
            requestingMention = false
        }
        .task(id: command) { await runCommand() }
        .task(id: model.protectedAvailable) {
            if model.protectedAvailable { await model.loadProtectedInfo() }
        }
    }

    /// Подключает окна и диалоги к истории.
    private var timelineWithPresentations: some View {
        timelineContent
        .overlay { messageMenuOverlay }
        .coordinateSpace(name: "workspace.history.overlay")
        .toolbar {
            if model.supportsWorkspaceCall {
                ToolbarItem(placement: .primaryAction) {
                    Button { showingWorkspaceCalls = true } label: {
                        Label("Join call", systemImage: "phone")
                    }
                    .disabled(!activeTab)
                }
                ToolbarItem(placement: .primaryAction) {
                    Button {
                        let id = workspaceAttempt
                        Task {
                            await WorkspaceLiveCall.shared.open(id: id, scope: model.routeForFiles.scopeID) {
                                let call = try await model.createWorkspaceCall(id)
                                workspaceAttempt = UUID().uuidString
                                return call
                            }
                        }
                    } label: { Label("Call", systemImage: "video") }
                    .disabled(!activeTab)
                }
            }
            if model.protectedAvailable {
                ToolbarItem(placement: .primaryAction) {
                    Button { showingProtectedKeys = true } label: {
                        Label("Encryption key", systemImage: "lock.shield")
                    }
                    .disabled(!activeTab || model.status != .ready)
                }
            }
            ToolbarItem(placement: .primaryAction) {
                Button { Task { await model.openFirstUnread() } } label: {
                    Label("First unread message", systemImage: "envelope.badge")
                }
                .disabled(model.status != .ready || !activeTab || !model.supportsFirstUnread || model.findingFirstUnread || positioning)
            }
            ToolbarItem(placement: .primaryAction) {
                Button { showingFiles = true } label: { Label("Files", systemImage: "folder") }
                    .disabled(model.status != .ready || model.files == nil || !activeTab || !model.supportsFiles)
            }
        }
        .alert(mentionID == nil ? "Unread messages" : "Mentioned message", isPresented: Binding(
            get: { model.firstUnreadMessage != nil },
            set: { if !$0 { model.dismissFirstUnreadMessage() } }
        )) { Button("OK", role: .cancel) { model.dismissFirstUnreadMessage() } } message: {
            if let notice = model.firstUnreadMessage {
                WorkspaceLocalizedText(notice.title)
            }
        }
    }

    /// Подключает подтверждения и конференцию к тому же окну истории.
    private var timelineWithCalls: some View {
        timelineWithPresentations
    }

    /// Загружает список встреч для открытого разговора.
    @MainActor private func loadWorkspaceCalls() async {
        workspaceCallsLoading = true
        workspaceCallsFailed = false
        defer { workspaceCallsLoading = false }
        do {
            let calls = try await model.listWorkspaceCalls()
            guard !Task.isCancelled else { return }
            workspaceCalls = calls
        } catch {
            if !Task.isCancelled { workspaceCallsFailed = true }
        }
    }

    /// Показывает листы истории поверх настроенной области сообщений.
    private var timelineWithSheets: some View {
        timelineWithCalls
        .sheet(isPresented: $showingWorkspaceCalls) {
            NavigationStack {
                List {
                    if workspaceCallsLoading {
                        ProgressView()
                    } else if workspaceCallsFailed {
                        Button("Retry") { Task { await loadWorkspaceCalls() } }
                    } else if workspaceCalls.isEmpty {
                        Text("No results").foregroundStyle(.secondary)
                    } else {
                        ForEach(workspaceCalls, id: \.self) { id in
                            Button {
                                showingWorkspaceCalls = false
                                Task {
                                    await WorkspaceLiveCall.shared.open(id: id, scope: model.routeForFiles.scopeID) {
                                        try await model.joinWorkspaceCall(id)
                                    }
                                }
                            } label: {
                                Label(String(id.prefix(8)), systemImage: "phone")
                            }
                        }
                    }
                }
                .navigationTitle("Join call")
                .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { showingWorkspaceCalls = false } } }
            }
            .task { await loadWorkspaceCalls() }
        }
        .sheet(isPresented: $showingProtectedKeys) {
            WorkspaceProtectedKeysScreen(model: model)
        }
        .sheet(isPresented: $showingFiles) {
            if let source = model.files {
                WorkspaceHistoryFilesScreen(route: model.routeForFiles, source: source)
            }
        }
        .sheet(item: $fragmentRow, onDismiss: finishFragmentForward) { row in
            WorkspaceQuoteFragmentPicker(text: row.body, forwarding: forwardingFragment) { fragment in
                guard appeared, activeTab, scenePhase == .active else { return }
                if forwardingFragment {
                    pendingFragmentForward = (row.id, row.body, fragment)
                    fragmentRow = nil
                } else {
                    model.replyFragment(to: row, fragment: fragment)
                }
            }
        }
        .sheet(isPresented: $showingReactionPicker, onDismiss: { reactionPickerActions = nil }) {
            WorkspaceReactionPicker { emoji in
                if let request = reactionPickerActions?.toggle(emoji) { perform(request) }
            }
        }
        .sheet(item: Binding(get: { model.openedQuote }, set: { _ in model.closeQuoteSource() })) { row in
            NavigationStack {
                ScrollView {
                    Group {
                        if let card = row.forwardCard {
                            WorkspaceForwardMessage(card: card)
                        } else {
                            Text(verbatim: row.quote?.answer ?? row.body)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .textSelection(.enabled)
                    .padding()
                }
                .workspaceNavigationTitle("Original message")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Close", action: model.closeQuoteSource)
                    }
                }
            }
        }
        .alert("Original message unavailable",
               isPresented: Binding(get: { model.failedToOpenQuote }, set: { _ in model.closeQuoteSource() })) {
            Button("OK", role: .cancel, action: model.closeQuoteSource)
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            if let channelTitle {
                WorkspaceTopicHistoryHeader(channelTitle: channelTitle, topicTitle: topicTitle, color: topicColor, compact: compactTopicHeader)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if selectedMessages != nil {
                selectionActions
            } else if model.status != .accessLost {
                WorkspaceTextComposer(model: model.composer, sendText: model.sendText, history: model, openQuote: { openQuote($0, nil) })
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
    }

    /// Связывает команды и системные подтверждения с текущим экраном.
    private var timelineWithActions: some View {
        timelineWithSheets
        .confirmationDialog(
            "Delete message?",
            isPresented: Binding(
                get: { deleteConfirmation != nil },
                set: { if !$0 { deleteConfirmation = nil } }
            ),
            titleVisibility: .visible,
            presenting: deleteConfirmation
        ) { request in
            Button("Delete", role: .destructive) {
                guard canConfirmDelete(request) else { return }
                Task { await model.perform(request) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("This deletes the message for everyone. It can’t be undone.")
        }
        .confirmationDialog("Delete selected messages?", isPresented: Binding(
            get: { !batchDelete.isEmpty }, set: { if !$0 { batchDelete = [] } }
        ), titleVisibility: .visible, presenting: batchDelete) { requests in
            Button("Delete", role: .destructive) { Task { await deleteSelected(requests) } }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("This deletes the messages for everyone. It can’t be undone.")
        }
        .alert("Couldn’t delete the selected messages", isPresented: $selectionFailed) {
            Button("OK", role: .cancel) {}
        }
        .confirmationDialog("Key request", isPresented: keyRequestPresented, titleVisibility: .visible) {
            keyRequestActions
        }
        .sheet(item: $forwardRequest, content: forwardPicker)
        .onChange(of: forwardAvailable) { _, available in
            if !available { forwardRequest = nil }
        }
        .modifier(WorkspaceReceivedAttachmentPreviewPresentation(model: model.receivedAttachmentPreview))
    }

    /// Открывает адресата после закрытия выделения, если исходная строка ещё доступна.
    private func finishFragmentForward() {
        defer { pendingFragmentForward = nil }
        guard let pending = pendingFragmentForward, appeared, activeTab, scenePhase == .active,
              let row = model.rows.first(where: { $0.id == pending.id && $0.body == pending.body }),
              !pending.fragment.isEmpty, row.body.contains(pending.fragment),
              var request = model.forwardRequest(for: [row.id]), request.source.sendFragment != nil else { return }
        request.fragment = pending.fragment
        forwardRequest = request
    }

    /// Проверяет права для текущего набора сообщений на активном экране.
    private var forwardAvailable: Bool {
        guard let request = forwardRequest, appeared, activeTab, scenePhase == .active else { return false }
        return request.messageIDs.allSatisfy { model.canForward($0) }
    }

    /// Открывает один выбор получателя для текущего набора сообщений.
    private func forwardPicker(_ request: WorkspaceForwardRequest) -> some View {
        WorkspaceForwardPicker(
            request: request,
            isCurrent: { forwardRequest?.id == request.id && forwardAvailable },
            dismiss: { if forwardRequest?.id == request.id { forwardRequest = nil } },
            onSent: { clearSelection() }
        )
    }

    private var keyRequestPresented: Binding<Bool> {
        Binding(get: { keyRequestID != nil }, set: { if !$0 { keyRequestID = nil } })
    }

    @ViewBuilder private var keyRequestActions: some View {
        if let id = keyRequestID {
            if keyCanGrant {
                Button("Grant access") { Task { await model.respondKey(id, grant: true) } }
            }
            if keyCanReject {
                Button("Reject", role: .destructive) { Task { await model.respondKey(id, grant: false) } }
            }
        }
        Button("Cancel", role: .cancel) {}
    }

    /// Выполняет действие с ключом только на активном экране.
    private func performKeyAction(_ row: WorkspaceHistoryRow) {
        guard appeared, activeTab, scenePhase == .active else { return }
        if row.protection == .locked {
            Task { await model.requestKey(row.id) }
        } else if row.protection == .keyRequest {
            Task {
                let (grant, reject) = await model.keyCapabilities(row.id)
                guard appeared, activeTab, scenePhase == .active, grant || reject else { return }
                keyCanGrant = grant
                keyCanReject = reject
                keyRequestID = row.id
            }
        }
    }

    /// Показывает историю и состояние загрузки сообщений.
    private var timelineContent: some View {
        let command = model.command

        return VStack(spacing: 0) {
            if model.rows.isEmpty && model.older == .end {
                if let status {
                    WorkspaceScreenStatus(state: status)
                        .frame(maxHeight: .infinity)
                }
            } else {
                if let status {
                    WorkspaceScreenStatus(state: status)
                }
                WorkspaceHistoryTimeline(
                    stickerSource: model.stickerSource,
                    history: timelineHistory,
                    position: model.firstUnreadPosition,
                    quoteJump: model.quoteJump,
                    older: model.older,
                    isRequestingOlder: command == .loadOlder,
                    canLoadOlder: appeared && activeTab && scenePhase == .active && !positioning
                        && model.status == .ready && command == nil && model.firstUnreadPosition == nil
                        && model.canRequestOlder
                        && timelineHistory.rows.first?.id == model.rows.first?.id,
                    loadOlder: model.loadOlder,
                    pollVoters: { try await model.pollVoters($0, $1, $2, $3) },
                    votePoll: { try await model.votePoll($0, $1, $2, $3) },
                    reactionNames: { row, emoji, publish in await model.reactionNames(rowID: row, emojiID: emoji, publish: publish) },
                    actions: model.actions(for:),
                    authorName: { id in
                        switch model.routeForFiles.conversation {
                        case .direct, .directMention: return topicTitle
                        case .topic: return model.authorName(id)
                        }
                    },
                    pendingActions: model.pendingActions,
                    perform: perform,
                    openMessageMenu: { row, actions, frame, showsTail, preview, reply, forward in
                        guard appeared, activeTab, scenePhase == .active,
                              model.actions(for: row) == actions else { return }
                        messageMenu = WorkspaceMessageMenuSelection(
                            row: row, actions: actions, bubbleFrame: frame, preview: preview,
                            showsTail: showsTail, reply: reply,
                            fragment: reply == nil ? nil : { forwardingFragment = false; fragmentRow = row },
                            forwardFragment: model.canForward(row.id) && !row.body.isEmpty
                                && model.forwardRequest(for: [row.id])?.source.sendFragment != nil
                                ? { forwardingFragment = true; fragmentRow = row } : nil,
                            forward: forward
                        )
                    },
                    openQuote: openQuote,
                    keyAction: performKeyAction,
                    visibility: visibility,
                    callsActive: appeared && activeTab && scenePhase == .active,
                    checkCall: { try await model.workspaceCallEnded($0, topic: $1) },
                    endedCallsOnJoin: model.endedCallsOnJoin,
                    joinCall: { row in
                        guard appeared, activeTab, scenePhase == .active else { return }
                        if row.callID != nil {
                            guard let id = row.nativeCallID else { return }
                            Task {
                                await WorkspaceLiveCall.shared.open(id: id, scope: model.routeForFiles.scopeID) { try await model.joinWorkspaceCall(id) }
                            }
                        }
                    },
                    canReply: model.canReply(to:),
                    reply: { row in
                        guard appeared, activeTab, scenePhase == .active else { return }
                        model.reply(to: row)
                    },
                    canForward: { model.canForward($0.id) },
                    forward: { row in
                        guard appeared, activeTab, scenePhase == .active else { return }
                        forwardRequest = model.forwardRequest(for: [row.id])
                    },
                    attachmentRoute: model.routeForFiles,
                    attachmentSource: model.receivedAttachmentPreview?.thumbnailSource,
                    inlineMediaCache: inlineMediaCache,
                    canOpenAttachment: appeared && activeTab && scenePhase == .active
                        && model.receivedAttachmentPreview?.hasAccess == true,
                    openAttachment: model.openReceivedAttachment(_:in:),
                    selectedMessages: selectedMessages,
                    toggleSelection: toggleSelection,
                    reportVisibility: { ids in
                        visibility.update(ids, history: timelineHistory)
                    },
                    reportScroll: { offset in
                        if !compactTopicHeader && offset > 48 { compactTopicHeader = true }
                        if compactTopicHeader && offset < 12 { compactTopicHeader = false }
                    },
                    reportMotion: { moving in
                        scrollMoving = moving
                        if !moving { publishRowsIfPossible() }
                    }
                )
                .id(viewportRevision)
            }
        }
    }

    /// Возвращает строки текущего окна с учётом активности вкладки и приложения.
    private var timelineHistory: WorkspaceHistoryRows {
        guard activeTab, scenePhase == .active else {
            return WorkspaceHistoryRows(model.rows.filter { $0.protection == .plain })
        }
        return displayedHistory ?? model.displayHistory
    }

    /// Показывает ранние строки после остановки прокрутки, сохраняя текущий жест.
    private func publishRowsIfPossible() {
        guard activeTab, scenePhase == .active else { return }
        let history = model.displayHistory
        if model.status == .ready, scrollMoving, model.firstUnreadPosition == nil,
           let current = displayedHistory,
           let overlap = history.rows.firstIndex(where: { current.indices[$0.id] != nil }), overlap > 0 {
            // Сохраняем текущий жест, пока ядро добавляет старые строки.
            displayedHistory = WorkspaceHistoryRows(Array(history.rows[overlap...]))
            return
        }
        displayedHistory = history
    }

    /// Выполняет только актуальную команду загрузки, выбранную моделью истории.
    private func runCommand() async {
        guard let command = model.command else { return }
        await model.run(command)
    }

    /// Расширяет область истории меню, не меняя размеры прокрутки.
    private var messageMenuOverlay: some View {
        GeometryReader { geometry in
            if let messageMenu {
                WorkspaceMessageActionsOverlay(
                    selection: messageMenu,
                    pending: model.pendingActions,
                    perform: perform,
                    chooseReaction: {
                        reactionPickerActions = messageMenu.actions
                        self.messageMenu = nil
                        showingReactionPicker = true
                    },
                    select: { toggleSelection(messageMenu.row.id) },
                    dismiss: { self.messageMenu = nil }
                )
                .frame(width: geometry.size.width, height: geometry.size.height)
            }
        }
        .sensoryFeedback(.impact(weight: .medium), trigger: messageMenu?.id) { oldID, newID in
            oldID == nil && newID != nil
        }
    }

    /// Ожидает устойчивый кадр после перехода к первому непрочитанному сообщению.
    private func positionFirstUnread(_ position: WorkspaceFirstUnreadPosition?) {
        guard let position else { return }
        positioning = true
        visibility.clear()
        model.reportVisibleRows(nil)
        viewportRevision = UUID()
        positionTask?.cancel()
        positionTask = Task {
            // Требуется новый устойчивый кадр после прокрутки, а не старый набор UUID.
            var stableFrames = 0
            for _ in 0..<30 {
                try? await Task.sleep(for: .milliseconds(100))
                if Task.isCancelled || !appeared || !activeTab || scenePhase != .active || showingFiles
                    || model.openedQuote != nil || model.receivedAttachmentPreview?.presentation != nil { break }
                if visibility.contains(position.messageID) {
                    stableFrames += 1
                    if stableFrames >= 2 { break }
                } else { stableFrames = 0 }
            }
            let confirm = stableFrames >= 2 && appeared && activeTab && scenePhase == .active
                && visibility.contains(position.messageID) && !showingFiles && model.openedQuote == nil
                && model.receivedAttachmentPreview?.presentation == nil
            if await model.finishFirstUnread(position, cancel: !confirm) {
                if confirm {
                    positioning = false
                    model.reportVisibleRows(visibilityActive
                        ? Set(visibility.ids.filter { timelineHistory[$0]?.unread == true }) : nil)
                } else {
                    visibility.clear()
                    viewportRevision = UUID()
                    positioning = false
                }
            }
        }
    }

    /// Передаёт нажатие по цитате только из активного экрана.
    private func openQuote(_ id: String, _ quotedID: String?) {
        guard appeared, activeTab, scenePhase == .active else { return }
        Task { await model.openQuoteSource(id, quotedID: quotedID) }
    }

    /// Разрешает отчёты о видимости только для активной истории без открытого превью.
    private var visibilityActive: Bool {
        !positioning && !requestingMention && (mentionID == nil || openedMention)
            && appeared && activeTab && scenePhase == .active && model.status == .ready
            && model.receivedAttachmentPreview?.presentation == nil && model.openedQuote == nil
    }

    /// Проверяет активный экран и тот же адрес строки при открытии и подтверждении.
    private func canConfirmDelete(_ request: WorkspaceMessageActions.Request) -> Bool {
        appeared && activeTab && scenePhase == .active && visibility.contains(request.target.messageID)
            && model.rows.first(where: { $0.id == request.target.messageID })
                .flatMap(model.actions(for:))?.deleteRequest == request
    }

    /// Выбирает только подтверждённое обычное сообщение из текущей истории.
    private func toggleSelection(_ id: String) {
        guard appeared, activeTab, scenePhase == .active, !deletingSelection,
              model.status == .ready, let row = model.rows.first(where: { $0.id == id }),
              row.delivery == .confirmed, row.protection == .plain else { return }
        var selection = selectedMessages ?? []
        if !selection.insert(id).inserted { selection.remove(id) }
        selectedMessages = selection
    }

    /// Закрывает панель при уходе из разговора или потере доступа.
    private func clearSelection() {
        selectedMessages = nil
        batchDelete = []
    }

    /// Сохраняет порядок сообщений из истории для групповых действий.
    private var selectedRows: [WorkspaceHistoryRow] {
        let selection = selectedMessages ?? []
        return model.rows.filter { selection.contains($0.id) }
    }

    /// Показывает действия только когда все выбранные строки их поддерживают.
    private var selectionActions: some View {
        let rows = selectedRows
        let deletes = rows.compactMap { model.actions(for: $0)?.deleteRequest }
        return VStack(alignment: .leading, spacing: 8) {
            Text("Selected messages: \(rows.count)")
                .font(.caption)
                .foregroundStyle(WorkspaceColors.secondaryText)
            HStack {
                Button(role: .destructive) { batchDelete = deletes } label: {
                    Label("Delete", systemImage: "trash")
                }
                .disabled(rows.isEmpty || deletes.count != rows.count)
                Spacer(minLength: 4)
                Button("Cancel", action: clearSelection)
                Button {
                    forwardRequest = model.forwardRequest(for: rows.map(\.id))
                } label: {
                    Label("Forward", systemImage: "arrowshape.turn.up.right")
                }
                .disabled(rows.isEmpty || !rows.allSatisfy { model.canForward($0.id) })
            }
            .buttonStyle(.bordered)
            .disabled(deletingSelection)
            if deletingSelection { ProgressView() }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(WorkspaceColors.Chat.rowFill)
        .accessibilityIdentifier("workspace.history.selection")
    }

    /// Перепроверяет право перед каждой отправкой команды и оставляет неудавшиеся строки в выборе.
    private func deleteSelected(_ requests: [WorkspaceMessageActions.Request]) async {
        guard !deletingSelection else { return }
        deletingSelection = true
        defer { deletingSelection = false }
        for request in requests {
            let id = request.target.messageID
            guard appeared, activeTab, scenePhase == .active, !Task.isCancelled,
                  selectedMessages?.contains(id) == true else { return }
            let allowed = model.rows.first(where: { $0.id == id }).flatMap(model.actions(for:))?.deleteRequest
            guard allowed == request else { selectionFailed = true; return }
            await model.perform(request)
            guard appeared, activeTab, selectedMessages != nil else { return }
            if model.actionFailure != nil {
                selectionFailed = true
                return
            }
            selectedMessages?.remove(id)
        }
        clearSelection()
    }

    /// Открывает подтверждение удаления или передаёт обычное действие модели.
    private func perform(_ request: WorkspaceMessageActions.Request) {
        if request.action == .copyLink {
            guard appeared, activeTab, scenePhase == .active, visibility.contains(request.target.messageID) else { return }
            let epoch = clipboardEpoch
            Task {
                guard let link = await model.copyLink(request), clipboardActive, clipboardEpoch == epoch,
                      visibility.contains(request.target.messageID) else { return }
                UIPasteboard.general.string = link
            }
        } else if request.action == .delete {
            if canConfirmDelete(request) { deleteConfirmation = request }
        } else {
            Task { await model.perform(request) }
        }
    }

    /// Сообщает о пустой истории только после загрузки всех доступных страниц.
    private var status: WorkspaceScreenStatus.State? {
        switch model.status {
        case .loading:
            .loading(title: workspaceLocalized("Loading history"))
        case .ready:
            if model.rows.isEmpty && model.older == .end {
                .empty(title: workspaceLocalized("No messages yet"), message: nil)
            } else {
                nil
            }
        case .failed:
            if model.command == .retry {
                .loading(title: workspaceLocalized("Loading history"))
            } else {
                .error(
                    title: workspaceLocalized("Couldn’t load history"),
                    message: nil,
                    retryTitle: workspaceLocalized("Try again"),
                    retry: model.retry
                )
            }
        case .accessLost:
            .empty(title: workspaceLocalized("Chat access was lost"), message: nil)
        }
    }
}

/// Показывает канал и тему, оставляя название темы при прокрутке.
private struct WorkspaceTopicHistoryHeader: View {
    let channelTitle: String
    let topicTitle: String
    let color: UInt32?
    let compact: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if !compact {
                Text(verbatim: channelTitle)
                    .font(WorkspaceType.messengerListTitle)
                    .lineLimit(1)
            }
            HStack(spacing: 5) {
                Capsule()
                    .fill(WorkspaceColors.Chat.topicAccent(color))
                    .frame(width: 3, height: 14)
                    .accessibilityHidden(true)
                Text(verbatim: "# \(topicTitle)")
                    .font(compact ? WorkspaceType.messengerListTitle : WorkspaceType.messengerListCaption)
                    .lineLimit(1)
            }
        }
        .foregroundStyle(WorkspaceColors.primaryText)
        .frame(maxWidth: .infinity, minHeight: compact ? 46 : 66, alignment: .leading)
        .padding(.horizontal, 16)
        .background(WorkspaceColors.Chat.rowFill, in: .rect(bottomLeadingRadius: 12, bottomTrailingRadius: 12))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}

/// Хранит видимость отдельно от экрана, чтобы прокрутка не обновляла весь экран.
@MainActor
@Observable
final class WorkspaceHistoryVisibility {
    private(set) var ids: Set<String> = []
    private(set) var callIDs: Set<String> = []

    /// Обновляет только изменившиеся наборы. Звонки отслеживаются отдельно от остальных строк.
    func update(_ ids: Set<String>, history: WorkspaceHistoryRows) {
        if self.ids != ids { self.ids = ids }
        refreshCalls(history: history)
    }

    /// Учитывает изменение карточки звонка при прежнем наборе видимых строк.
    func refreshCalls(history: WorkspaceHistoryRows) {
        let calls = Set(ids.filter { history[$0]?.nativeCallID != nil })
        if callIDs != calls { callIDs = calls }
    }

    /// Проверяет актуальную видимость в обработчике действия.
    func contains(_ id: String) -> Bool { ids.contains(id) }

    /// Сбрасывает видимость при уходе с экрана или новом позиционировании.
    func clear() {
        if !callIDs.isEmpty { callIDs = [] }
        if !ids.isEmpty { ids = [] }
    }
}

/// Передаёт изменения видимости модели без подписки родительского экрана на каждый кадр.
private struct WorkspaceHistoryVisibilityObserver: View {
    let visibility: WorkspaceHistoryVisibility
    let model: WorkspaceHistoryModel
    let history: WorkspaceHistoryRows
    let active: Bool
    let deleteRequest: WorkspaceMessageActions.Request?
    let canConfirmDelete: (WorkspaceMessageActions.Request) -> Bool
    let closeDelete: () -> Void

    private struct Participants: Equatable {
        let visible: Set<String>?
        let authors: Set<String>
    }

    /// Возвращает строки для чтения и загрузки участников только на активном экране.
    private var visible: Set<String>? { active ? visibility.ids : nil }

    /// Выбирает последние входящие строки групп для загрузки имени автора.
    private var participants: Participants {
        guard case .topic = model.routeForFiles.conversation, let visible else {
            return .init(visible: visible, authors: [])
        }
        let authors = Set(visible.compactMap { id -> String? in
            guard let index = history.indices[id] else { return nil }
            let row = history.rows[index]
            guard row.direction == .incoming, row.authorID != nil else { return nil }
            if index + 1 < history.rows.count,
               WorkspaceHistoryTimeline.sharesMessageGroup(row, history.rows[index + 1]) { return nil }
            return row.id
        })
        return .init(visible: visible, authors: authors)
    }

    /// Выбирает непрочитанные строки видимой области.
    private var readable: Set<String>? {
        visible.map { Set($0.filter { history[$0]?.unread == true }) }
    }

    /// Обновляет подписки и закрывает подтверждение при потере доступа к строке.
    var body: some View {
        Color.clear
            .allowsHitTesting(false)
            .accessibilityHidden(true)
            .onChange(of: model.displayRevision) { _, _ in
                visibility.refreshCalls(history: model.displayHistory)
            }
            .onChange(of: participants, initial: true) { _, value in
                model.reportReactionVisibility(value.visible, authorRows: value.authors)
            }
            .onChange(of: readable, initial: true) { _, value in
                model.reportVisibleRows(value)
            }
            .onChange(of: deleteRequest.map(canConfirmDelete) ?? false) { _, available in
                if !available, deleteRequest != nil { closeDelete() }
            }
    }
}

/// Нативная прокрутка отсчитывает смещение от новых сообщений.
private struct WorkspaceHistoryTimeline: View {
    let stickerSource: WorkspaceStickerSource?
    let history: WorkspaceHistoryRows
    private var rows: [WorkspaceHistoryRow] { history.rows }
    let position: WorkspaceFirstUnreadPosition?
    let quoteJump: WorkspaceQuoteJump?
    let older: WorkspaceHistorySnapshot.Older
    let isRequestingOlder: Bool
    let canLoadOlder: Bool
    let loadOlder: () -> Void
    let pollVoters: (String, String, String, String?) async throws -> ([String], String?)
    let votePoll: (String, String, String, Bool) async throws -> Void
    let reactionNames: (String, String, @MainActor (String, String) -> Void) async -> Void
    let actions: (WorkspaceHistoryRow) -> WorkspaceMessageActions?
    let authorName: (String) -> String?
    let pendingActions: Set<WorkspaceMessageActions.Request>
    let perform: (WorkspaceMessageActions.Request) -> Void
    let openMessageMenu: (WorkspaceHistoryRow, WorkspaceMessageActions, CGRect, Bool, AnyView, (() -> Void)?, (() -> Void)?) -> Void
    let openQuote: (String, String?) -> Void
    let keyAction: (WorkspaceHistoryRow) -> Void
    let visibility: WorkspaceHistoryVisibility
    let callsActive: Bool
    let checkCall: (String, String) async throws -> Bool
    let endedCallsOnJoin: Set<String>
    let joinCall: (WorkspaceHistoryRow) -> Void
    let canReply: (WorkspaceHistoryRow) -> Bool
    let reply: (WorkspaceHistoryRow) -> Void
    let canForward: (WorkspaceHistoryRow) -> Bool
    let forward: (WorkspaceHistoryRow) -> Void
    let attachmentRoute: WorkspaceHistoryRoute
    let attachmentSource: WorkspaceReceivedAttachmentPreviewSource?
    let inlineMediaCache: WorkspaceInlineMediaCache
    let canOpenAttachment: Bool
    let openAttachment: (WorkspaceReceivedAttachment, WorkspaceHistoryRow) -> Void
    let selectedMessages: Set<String>?
    let toggleSelection: (String) -> Void
    let reportVisibility: (Set<String>) -> Void
    let reportScroll: (CGFloat) -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var highlightedID: String?
    let reportMotion: (Bool) -> Void

    @State private var motionTask: Task<Void, Never>?
    @State private var scrollID: String?
    @State private var nearTop: String?
    @State private var settledFirstID: String?
    @Namespace private var viewport
    @State private var mediaIDs: Set<String> = []
    @State private var photoIDs: Set<String> = []

    var body: some View {
        GeometryReader { geometry in
            ScrollViewReader { scroll in
            ScrollView {
                // Строки идут от старых к новым, а короткая история остаётся у нижнего края.
                LazyVStack(spacing: 0) {
                    ForEach(rows) { row in
                        let index = history.indices[row.id] ?? 0
                        let nextRow = index + 1 < rows.count ? rows[index + 1] : nil
                        let showsTail = nextRow.map { !Self.sharesMessageGroup(row, $0) } ?? true
                        let incoming = row.direction == .incoming
                        let rowActions = actions(row)
                        let showsReactions = rowActions.map { !$0.reactions.isEmpty } ?? false
                        HStack(alignment: .center, spacing: 0) {
                            if let selectedMessages {
                                selectionControl(row, selected: selectedMessages.contains(row.id))
                            }
                            WorkspaceHistoryBubble(
                            row: row,
                            stickerSource: stickerSource,
                            authorName: row.authorID.flatMap(authorName),
                            showsTail: showsTail,
                            maxWidth: geometry.size.width * 0.8,
                            actions: rowActions,
                            pollVoters: { question, option, marker in try await pollVoters(row.id, question, option, marker) },
                            votePoll: { question, option, selected in try await votePoll(row.id, question, option, selected) },
                            reactionNames: { emoji, publish in await reactionNames(row.id, emoji, publish) },
                            pendingActions: pendingActions,
                            perform: perform,
                            openMessageMenu: { frame, showsTail, preview in
                                guard let actions = actions(row) else { return }
                                openMessageMenu(
                                    row, actions, frame, showsTail, preview,
                                    canReply(row) ? { reply(row) } : nil,
                                    canForward(row) ? { forward(row) } : nil
                                )
                            },
                            reply: canReply(row) ? { reply(row) } : nil,
                            forward: canForward(row) ? { forward(row) } : nil,
                            openQuote: openQuote,
                            keyAction: { keyAction(row) },
                            callVisible: callsActive && visibility.callIDs.contains(row.id),
                            checkCall: checkCall,
                            endedOnJoin: row.nativeCallID.map(endedCallsOnJoin.contains) ?? false,
                            joinCall: { joinCall(row) },
                            quoteOriginal: row.quote.flatMap { quote in
                                history[quote.sourceID].flatMap { original in
                                    original.replyTopic != nil && original.replyTopic == row.replyTopic ? original : nil
                                }
                            },
                            attachmentRoute: attachmentRoute,
                            attachmentSource: attachmentSource,
                            canOpenAttachment: canOpenAttachment,
                            thumbnailEnabled: mediaIDs.contains(row.id),
                            photoEnabled: photoIDs.contains(row.id),
                            openAttachment: openAttachment
                            )
                            .overlay {
                                if highlightedID == row.id {
                                    RoundedRectangle(cornerRadius: 8)
                                        .fill(WorkspaceColors.Chat.accent.opacity(0.20))
                                        .allowsHitTesting(false)
                                        .accessibilityHidden(true)
                                }
                            }
                            .allowsHitTesting(selectedMessages == nil)
                            .padding(.leading, incoming ? 36 : 0)
                        }
                            .frame(maxWidth: .infinity)
                            .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
                            .background {
                                GeometryReader { rowGeometry in
                                    Color.clear.preference(
                                        key: WorkspaceHistoryFrames.self,
                                        value: [row.id: rowGeometry.frame(in: .named(viewport))]
                                    )
                                }
                            }
                            // У реакций нижний отступ уже входит в область нажатия.
                            .padding(.bottom, nextRow != nil && !showsReactions ? WorkspaceMetrics.Chat.rowPadding : 0)
                            .accessibilitySortPriority(Double(rows.count - index))
                    }
                }
                .scrollTargetLayout()
                .frame(minHeight: geometry.size.height, alignment: .bottom)
                .accessibilityElement(children: .contain)
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.frame(in: .named(viewport)).maxY - geometry.size.height
                } action: { reportScroll($0) }
                .background {
                    GeometryReader { content in
                        let top = content.frame(in: .named(viewport)).minY
                        Color.clear.preference(key: WorkspaceHistoryTop.self,
                            value: OlderTrigger(top: top, height: geometry.size.height, firstID: rows.first?.id, enabled: true).shouldLoad
                                ? (rows.first?.id ?? "") : nil)
                    }
                }
            }
            .contentMargins(.bottom, WorkspaceMetrics.Chat.rowPadding, for: .scrollContent)
            .modifier(WorkspaceHistoryScrollEdges())
            .modifier(WorkspaceHistoryMotion(report: reportMotion))
            .defaultScrollAnchor(.bottom)
            .scrollPosition(id: $scrollID)
            .clipped()
            .task(id: position?.token) {
                if let position {
                    await Task.yield()
                    scroll.scrollTo(position.messageID, anchor: .center)
                }
            }
            .task(id: quoteJump.map { jump in
                "\(jump.token)-\(history[jump.messageID] != nil)"
            }) {
                highlightedID = nil
                guard let quoteJump else { return }
                await Task.yield()
                guard !Task.isCancelled, history[quoteJump.messageID] != nil else { return }
                if quoteJump.shouldScroll {
                    scroll.scrollTo(quoteJump.messageID, anchor: .center)
                }
                if reduceMotion {
                    highlightedID = quoteJump.messageID
                } else {
                    withAnimation(.easeIn(duration: 0.15)) { highlightedID = quoteJump.messageID }
                }
                do {
                    try await Task.sleep(for: .seconds(1.2))
                } catch { return }
                if reduceMotion {
                    highlightedID = nil
                } else {
                    withAnimation(.easeOut(duration: 0.25)) { highlightedID = nil }
                }
            }
            .onDisappear {
                motionTask?.cancel()
                motionTask = nil
            }
            .onPreferenceChange(WorkspaceHistoryTop.self) { nearTop = $0 }
            .task(id: rows.first?.id) {
                let firstID = rows.first?.id
                if let settledFirstID, settledFirstID != firstID,
                   history[settledFirstID] != nil {
                    // После добавления старых строк ждём обновления геометрии.
                    try? await Task.sleep(for: .milliseconds(150))
                    guard !Task.isCancelled else { return }
                }
                settledFirstID = firstID
            }
            .task(id: olderRequest) {
                let request = olderRequest
                if request.enabled && (request.nearTop == request.firstID || rows.isEmpty) { loadOlder() }
            }
            .onPreferenceChange(WorkspaceHistoryFrames.self) { latest in
                updateVisibility(latest, size: geometry.size)
            }
            }
        }
        .coordinateSpace(name: viewport)
    }

    /// Раздельно считает видимость для истории и миниатюр.
    private func updateVisibility(_ latest: [String: CGRect], size: CGSize) {
        if #unavailable(iOS 18.0) {
            reportMotion(true)
            motionTask?.cancel()
            motionTask = Task {
                try? await Task.sleep(for: .milliseconds(180))
                guard !Task.isCancelled else { return }
                reportMotion(false)
            }
        }
        let relevant = latest.filter { id, _ in
            guard let row = history[id] else { return false }
            return id == position?.messageID || row.nativeCallID != nil || row.unread || row.deletable || !row.receivedAttachments.isEmpty || !row.reactions.isEmpty || row.direction == .incoming
        }
        let overlapping = Set<String>(relevant.compactMap { id, frame -> String? in
            guard history[id]?.receivedAttachments.isEmpty == false,
                  WorkspaceHistoryFrames.mediaEligible(frame, size: size, photo: false) else { return nil }
            return id
        })
        let nearbyPhotos = Set<String>(relevant.compactMap { id, frame -> String? in
            guard history[id]?.receivedAttachments.contains(where: { $0.kind == .image }) == true,
                  WorkspaceHistoryFrames.mediaEligible(frame, size: size, photo: true) else { return nil }
            return id
        })
        if photoIDs != nearbyPhotos { photoIDs = nearbyPhotos }
        if mediaIDs != overlapping { mediaIDs = overlapping }
        func targets(_ ids: Set<String>, photosOnly: Bool) -> Set<WorkspaceReceivedAttachmentTarget> {
            Set(ids.compactMap { history[$0] }.flatMap { row in
                row.receivedAttachments.filter { !photosOnly || $0.kind == .image }.map {
                    WorkspaceReceivedAttachmentTarget(route: attachmentRoute, messageID: row.id, referenceID: $0.id)
                }
            })
        }
        let active = targets(overlapping, photosOnly: false)
        inlineMediaCache.setActive(active)
        inlineMediaCache.cancelUnneededLoads(active.union(targets(nearbyPhotos, photosOnly: true)))
        reportVisibility(WorkspaceHistoryFrames.visible(relevant, in: size))
    }

    /// Связывает запрос с измеренной страницей и её готовностью.
    private var olderRequest: OlderRequest {
        OlderRequest(nearTop: nearTop, firstID: rows.first?.id ?? "",
                     enabled: canLoadOlder && older == .available
                         && (rows.isEmpty || settledFirstID == rows.first?.id))
    }
    /// Связывает флажок с видимой подтверждённой строкой.
    private func selectionControl(_ row: WorkspaceHistoryRow, selected: Bool) -> some View {
        Button { toggleSelection(row.id) } label: {
            Image(systemName: selected ? "checkmark.square.fill" : "square")
                .foregroundStyle(selected ? WorkspaceColors.Chat.accent : WorkspaceColors.secondaryText)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .opacity(row.delivery == .confirmed && row.protection == .plain ? 1 : 0)
        .disabled(row.delivery != .confirmed || row.protection != .plain)
        .accessibilityHidden(row.delivery != .confirmed || row.protection != .plain)
        .accessibilityLabel(selected ? "Deselect message" : "Select message")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// Группирует только соседние сообщения с известным автором в один день.
    fileprivate static func sharesMessageGroup(_ first: WorkspaceHistoryRow, _ next: WorkspaceHistoryRow) -> Bool {
        guard first.direction == next.direction,
              let authorID = first.authorID, authorID == next.authorID,
              let firstDate = first.sentAt, let nextDate = next.sentAt else { return false }
        return Calendar.current.isDate(firstDate, inSameDayAs: nextDate)
    }

}

/// Сообщает экрану о жесте и инерции прокрутки.
private struct WorkspaceHistoryMotion: ViewModifier {
    let report: (Bool) -> Void // Передаёт состояние прокрутки экрану

    @ViewBuilder
    func body(content: Content) -> some View {
        if #available(iOS 18.0, *) {
            content.onScrollPhaseChange { _, phase in
                report(phase != .idle)
            }
        } else {
            content
        }
    }
}

/// Передаёт положение начала истории относительно окна прокрутки.
private struct WorkspaceHistoryTop: PreferenceKey {
    static let defaultValue: String? = nil

    static func reduce(value: inout String?, nextValue: () -> String?) {
        value = nextValue() ?? value
    }
}

/// Сверяет сигнал прокрутки с текущей первой строкой.
private struct OlderRequest: Equatable {
    let nearTop: String? // Первая строка измеренной страницы
    let firstID: String // Первая строка текущей страницы
    let enabled: Bool // Доступна следующая страница
}

/// Запрашивает следующую страницу за одно окно до начала истории.
struct OlderTrigger: Equatable {
    let top: CGFloat? // Координата начала истории в окне
    let height: CGFloat // Высота окна в точках
    let firstID: String? // Первая загруженная строка
    let enabled: Bool // Модель готова принять запрос

    var shouldLoad: Bool {
        guard enabled, firstID != nil, height > 0, let top else { return false }
        return top >= -height
    }

}

/// Хранит кадры строк в координатах обрезанного окна прокрутки.
struct WorkspaceHistoryFrames: PreferenceKey {
    static let defaultValue: [String: CGRect] = [:]

    static func reduce(value: inout [String: CGRect], nextValue: () -> [String: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { _, latest in latest })
    }

    /// Фото готовится в полосе 120 точек, видео только при пересечении окна.
    static func mediaEligible(_ frame: CGRect, size: CGSize, photo: Bool) -> Bool {
        let viewport = CGRect(origin: .zero, size: size).insetBy(dx: 0, dy: photo ? -120 : 0)
        return !frame.intersection(viewport).isEmpty
    }

    /// Для высокой строки достаточно половины доступного окна.
    static func visible(_ frames: [String: CGRect], in size: CGSize) -> Set<String> {
        let viewport = CGRect(origin: .zero, size: size)
        return Set(frames.compactMap { id, frame in
            let intersection = frame.intersection(viewport)
            let requiredHeight = min(frame.height, viewport.height) / 2
            return requiredHeight > 0 && !intersection.isEmpty && intersection.height >= requiredHeight ? id : nil
        })
    }
}

/// Убирает системное размытие, которое перекрывает перевёрнутую историю на iOS 26.
private struct WorkspaceHistoryScrollEdges: ViewModifier {
    func body(content: Content) -> some View {
        if #available(iOS 26.0, *) {
            content.scrollEdgeEffectHidden()
        } else {
            content
        }
    }
}

/// Пузырь сообщения использует общую типографику и цвета, которые учитывают тему.
private struct WorkspaceHistoryBubble: View {
    let row: WorkspaceHistoryRow
    let stickerSource: WorkspaceStickerSource?
    let authorName: String?
    let showsTail: Bool
    let maxWidth: CGFloat
    let actions: WorkspaceMessageActions?
    let pollVoters: (String, String, String?) async throws -> ([String], String?)
    let votePoll: (String, String, Bool) async throws -> Void
    let reactionNames: (String, @MainActor (String, String) -> Void) async -> Void
    let pendingActions: Set<WorkspaceMessageActions.Request>
    let perform: (WorkspaceMessageActions.Request) -> Void
    let openMessageMenu: (CGRect, Bool, AnyView) -> Void
    let reply: (() -> Void)?
    let forward: (() -> Void)?
    let openQuote: (String, String?) -> Void
    let keyAction: () -> Void
    let callVisible: Bool
    let checkCall: (String, String) async throws -> Bool
    let endedOnJoin: Bool
    let joinCall: () -> Void
    let quoteOriginal: WorkspaceHistoryRow?
    let attachmentRoute: WorkspaceHistoryRoute
    let attachmentSource: WorkspaceReceivedAttachmentPreviewSource?
    let canOpenAttachment: Bool
    let thumbnailEnabled: Bool
    let photoEnabled: Bool
    let openAttachment: (WorkspaceReceivedAttachment, WorkspaceHistoryRow) -> Void

    private enum CallStatus {
        case checking, available, ended, failed
    }

    @State private var callStatus = CallStatus.checking
    @State private var callRetry = 0
    @State private var renderCache = WorkspaceHistoryRenderCache()

    private var outgoing: Bool { row.direction == .outgoing }

    var body: some View {
        let _ = renderCache.prepare(row)
        VStack(alignment: outgoing ? .trailing : .leading, spacing: 0) {
            if let actions, reply != nil || forward != nil || actions.allowsReactions || actions.editRequest != nil || actions.deleteRequest != nil || actions.canCopyLink {
                interactiveBubble
                    .contentShape(.contextMenuPreview, WorkspaceHistoryBubbleContextShape(outgoing: outgoing, showsTail: showsTail))
                    .contentShape(.interaction, WorkspaceHistoryBubbleContextShape(outgoing: outgoing, showsTail: showsTail))
                    .onGeometryChange(for: CGRect.self) { $0.frame(in: .named("workspace.history.overlay")) } action: { renderCache.bubbleFrame = $0 }
                    .onLongPressGesture(minimumDuration: 0.45, maximumDistance: 12) {
                        openMessageMenu(renderCache.bubbleFrame, showsTail, AnyView(bubble(preview: true)))
                    }
            } else {
                interactiveBubble
            }
            if let actions, !actions.reactions.isEmpty {
                WorkspaceMessageReactionChips(actions: actions, pending: pendingActions, perform: perform, loadNames: reactionNames)
            }
        }
        .frame(maxWidth: maxWidth, alignment: outgoing ? .trailing : .leading)
        .frame(maxWidth: .infinity, alignment: outgoing ? .trailing : .leading)
        .task(id: "\(row.nativeCallID ?? ""):\(callVisible):\(callRetry):\(endedOnJoin)") {
            guard callVisible, !endedOnJoin, let id = row.nativeCallID, let topic = row.callTopicID else { return }
            while !Task.isCancelled {
                do {
                    let ended = try await checkCall(id, topic)
                    guard !Task.isCancelled else { return }
                    callStatus = ended ? .ended : .available
                    if ended { return }
                    try await Task.sleep(for: .seconds(15))
                } catch {
                    if !Task.isCancelled { callStatus = .failed }
                    return
                }
            }
        }
    }

    /// Действие доступно по всей карточке звонка, пока его можно выполнить.
    @ViewBuilder
    private var interactiveBubble: some View {
        if row.nativeCallID != nil, row.quote == nil, row.quoteBlocks == nil,
           row.forwardCard == nil, row.receivedAttachments.isEmpty,
           !endedOnJoin, callStatus == .available || callStatus == .failed {
            Button {
                if callStatus == .available {
                    joinCall()
                } else {
                    callStatus = .checking
                    callRetry += 1
                }
            } label: {
                bubble()
            }
            .buttonStyle(.plain)
            .accessibilityHint(callStatus == .available ? Text("Connect to call") : Text("Retry"))
        } else {
            bubble()
        }
    }

    /// Оставляет текст и время одним элементом, а чипы доступны отдельно.
    private func bubble(preview: Bool = false) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            if row.quoteBlocks == nil, let quote = row.quote {
                Button {
                    openQuote(quote.sourceID, row.delivery == .confirmed ? row.id : nil)
                } label: {
                    quoteCard(
                        author: quoteOriginal?.direction == .outgoing ? workspaceLocalized("You") : quote.author,
                        fragment: quote.fragment ?? quoteOriginal?.quote?.answer
                            ?? quoteOriginal?.body ?? workspaceLocalized("Original message")
                    )
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("workspace.history.open-quote")
                .padding(.bottom, 4)
            }
            if row.quote == nil && row.quoteBlocks == nil && row.forwardCard == nil {
                attachmentRows(preview: preview)
            }
            Group {
                if row.nativeCallID != nil {
                    message
                } else if row.quoteBlocks != nil || row.receivedAttachments.contains(where: { $0.kind == .image || $0.kind == .video }) {
                    VStack(alignment: .leading, spacing: 4) {
                        message
                        metadata.frame(maxWidth: .infinity, alignment: .trailing)
                    }
                } else {
                    ViewThatFits(in: .horizontal) {
                        HStack(alignment: .firstTextBaseline, spacing: WorkspaceMetrics.Chat.rowSpacing) {
                            message.fixedSize(horizontal: true, vertical: false)
                            metadata
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            message.fixedSize(horizontal: false, vertical: true)
                            metadata.frame(maxWidth: .infinity, alignment: .trailing)
                        }
                    }
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityValue(outgoing ? Text("Outgoing message") : Text("Incoming message"))
            if row.quote != nil || row.quoteBlocks != nil || row.forwardCard != nil {
                attachmentRows(preview: preview)
            }
        }
        .padding(12)
        .background {
            if showsTail {
                UnevenRoundedRectangle(
                    topLeadingRadius: WorkspaceMetrics.Chat.cornerRadius,
                    bottomLeadingRadius: outgoing ? WorkspaceMetrics.Chat.cornerRadius : 0,
                    bottomTrailingRadius: outgoing ? 0 : WorkspaceMetrics.Chat.cornerRadius,
                    topTrailingRadius: WorkspaceMetrics.Chat.cornerRadius
                ).fill(bubbleFill)
            } else {
                RoundedRectangle(cornerRadius: WorkspaceMetrics.Chat.cornerRadius)
                    .fill(bubbleFill)
            }
        }
        .overlay(alignment: outgoing ? .bottomTrailing : .bottomLeading) {
            if showsTail {
                WorkspaceHistoryBubbleTail(outgoing: outgoing)
                    .fill(bubbleFill)
                    .frame(width: WorkspaceHistoryBubbleTail.width, height: WorkspaceHistoryBubbleTail.height)
                    .offset(x: outgoing ? WorkspaceHistoryBubbleTail.overlap : WorkspaceHistoryBubbleTail.width - 2 * WorkspaceHistoryBubbleTail.overlap)
                    .allowsHitTesting(false)
            }
        }
        .padding(.leading, !outgoing ? WorkspaceHistoryBubbleTail.width : 0)
        .padding(.trailing, outgoing ? WorkspaceHistoryBubbleTail.width : 0)
        .overlay(alignment: .bottomLeading) {
            if !preview, !outgoing, showsTail {
                WorkspaceCatalogAvatar(title: authorName ?? "", userID: row.authorID, initialsSize: 11)
                    .frame(width: 30, height: 30)
                    .offset(x: -36)
                    .allowsHitTesting(false)
            }
        }
        .contentShape(.contextMenuPreview, WorkspaceHistoryBubbleContextShape(outgoing: outgoing, showsTail: showsTail))
    }

    /// Использует цвет карточки звонка для поверхности и хвоста сообщения.
    private var bubbleFill: Color {
        if row.nativeCallID != nil { return Color(red: 28 / 255.0, green: 43 / 255.0, blue: 32 / 255.0) }
        return outgoing ? WorkspaceColors.Chat.outgoingBubble : WorkspaceColors.Chat.rowFill
    }

    /// Размещает медиа сеткой, сохраняя карточки остальных файлов.
    @ViewBuilder private func attachmentRows(preview: Bool) -> some View {
        let groups = attachmentGroups(row.receivedAttachments)
        ForEach(Array(groups.enumerated()), id: \.offset) { index, group in
            if let first = group.first, first.kind == .image || first.kind == .video {
                VStack(spacing: 4) {
                    ForEach(Array(mediaRows(group).enumerated()), id: \.offset) { _, items in
                        HStack(alignment: .top, spacing: 4) {
                            ForEach(items) { attachment in
                                attachmentRow(attachment, preview: preview, ratio: items.count == 1 ? 304 / 197 : items.count == 2 ? 1.5 : 98.6667 / 100)
                                    .frame(maxWidth: .infinity)
                            }
                        }
                    }
                }
                .frame(maxWidth: 304)
                .padding(.horizontal, -8)
                .padding(.top, index == 0 && row.quote == nil && row.quoteBlocks == nil && row.forwardCard == nil ? -8 : 0)
                .padding(.bottom, 4)
            } else if let file = group.first {
                attachmentRow(file, preview: preview, ratio: 1)
            }
        }
    }

    /// Объединяет только соседние медиа, сохраняя порядок файлов в сообщении.
    private func attachmentGroups(_ attachments: [WorkspaceReceivedAttachment]) -> [[WorkspaceReceivedAttachment]] {
        var groups: [[WorkspaceReceivedAttachment]] = []
        var previousWasMedia = false
        for attachment in attachments {
            let isMedia = attachment.kind == .image || attachment.kind == .video
            if isMedia && previousWasMedia {
                groups[groups.count - 1].append(attachment)
            } else {
                groups.append([attachment])
            }
            previousWasMedia = isMedia
        }
        return groups
    }

    /// Выбирает число карточек в ряду по мобильной сетке.
    private func mediaRows(_ media: [WorkspaceReceivedAttachment]) -> [[WorkspaceReceivedAttachment]] {
        let patterns: [Int: [Int]] = [
            1: [1], 2: [2], 3: [3], 4: [2, 2], 5: [2, 3], 6: [3, 3],
            7: [2, 3, 2], 8: [3, 2, 3], 9: [3, 3, 3], 10: [3, 2, 3, 2]
        ]
        var result: [[WorkspaceReceivedAttachment]] = []
        var offset = 0
        while offset < media.count {
            let count = min(10, media.count - offset)
            for size in patterns[count] ?? [] {
                result.append(Array(media[offset..<(offset + size)]))
                offset += size
            }
        }
        return result
    }

    /// Связывает карточку с разрешённым просмотром текущей строки.
    private func attachmentRow(_ attachment: WorkspaceReceivedAttachment, preview: Bool, ratio: CGFloat) -> some View {
        WorkspaceReceivedAttachmentRow(
            attachment: attachment,
            target: .init(route: attachmentRoute, messageID: row.id, referenceID: attachment.id),
            source: preview ? nil : attachmentSource,
            enabled: canOpenAttachment && row.delivery == .confirmed,
            thumbnailEnabled: !preview && (attachment.kind == .image ? photoEnabled : thumbnailEnabled) && row.delivery == .confirmed,
            mediaRatio: ratio,
            onScreen: thumbnailEnabled
        ) {
            openAttachment(attachment, row)
        }
    }

    /// Отображает переданный моделью текст напрямую.
    @ViewBuilder private var message: some View {
        if row.protection == .locked {
            VStack(alignment: .leading, spacing: 6) {
                Text("Protected message")
                if row.keyRequestState == .requested {
                    Text("Key requested").foregroundStyle(.secondary)
                } else if row.keyRequestState == .sending {
                    ProgressView()
                } else {
                    if row.keyRequestState == .rejected {
                        Text("Key request rejected").foregroundStyle(.secondary)
                    }
                    Button("Request key", action: keyAction)
                }
            }
            .font(WorkspaceType.messageBody)
        } else if row.protection == .keyRequest {
            VStack(alignment: .leading, spacing: 6) {
                Text("Key request from \(row.body)")
                Button("Review request", action: keyAction)
            }
            .font(WorkspaceType.messageBody)
        } else if row.protection == .keyRequested {
            Label("Key requested", systemImage: "key")
                .font(WorkspaceType.messageBody)
        } else if row.protection == .keyGranted {
            Label("Key granted", systemImage: "key.fill")
                .font(WorkspaceType.messageBody)
        } else if row.protection == .keyRejected {
            Label("Key request rejected", systemImage: "key.slash")
                .font(WorkspaceType.messageBody)
        } else if row.protection == .keyAnnounced {
            Label("New encryption key", systemImage: "key.fill")
                .font(WorkspaceType.messageBody)
        } else if row.nativeCallID != nil {
            VStack(alignment: .leading, spacing: 8) {
                HStack(alignment: .top, spacing: 12) {
                    Text("Call")
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(Color(red: 38 / 255.0, green: 192 / 255.0, blue: 56 / 255.0))
                    Spacer(minLength: 12)
                    Image(systemName: "phone")
                        .font(.system(size: 21))
                        .foregroundStyle(Color(red: 38 / 255.0, green: 192 / 255.0, blue: 56 / 255.0))
                        .frame(width: 32, height: 32, alignment: .top)
                        .accessibilityHidden(true)
                }
                .frame(height: 16, alignment: .top)
                HStack(alignment: .bottom, spacing: 12) {
                    switch endedOnJoin ? CallStatus.ended : callStatus {
                    case .ended:
                        Text("Call ended")
                            .font(.system(size: 14))
                            .foregroundStyle(.white.opacity(0.5))
                    case .failed:
                        Text("Try again")
                            .font(.system(size: 14))
                            .foregroundStyle(.white.opacity(0.5))
                    case .checking:
                        ProgressView()
                    case .available:
                        EmptyView()
                    }
                    Spacer(minLength: 8)
                    metadata
                        .foregroundStyle(.white.opacity(0.5))
                }
                .frame(minHeight: 28, alignment: .bottom)
            }
            .frame(minWidth: 0, idealWidth: 242, maxWidth: 242, alignment: .topLeading)
            .frame(minHeight: 52, alignment: .topLeading)
        } else if let blocks = row.quoteBlocks {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                    switch block {
                    case let .text(text):
                        Text(verbatim: text).font(WorkspaceType.messageBody).foregroundStyle(WorkspaceColors.primaryText)
                    case let .quote(_, author, fragment):
                        quoteCard(author: author, fragment: fragment ?? workspaceLocalized("Original message"))
                    }
                }
            }
        } else if let poll = renderCache.poll(json: row.body) {
            WorkspacePollView(poll: poll, vote: votePoll, voters: pollVoters)
        } else if let card = row.forwardCard {
            WorkspaceForwardMessage(card: card)
        } else {
            let text = row.renderBody ?? row.quote?.answer ?? row.body
            VStack(alignment: .leading, spacing: 6) {
                if let stickerSource, let id = workspaceStickerID(text) {
                    WorkspaceStickerImage(id: id, source: stickerSource)
                        .frame(width: 150, height: 150)
                } else if !text.isEmpty || (row.receivedAttachments.isEmpty && row.callID == nil) {
                    Text(renderCache.messageText(text))
                        .environment(\.openURL, OpenURLAction { url in
                            guard url.scheme?.lowercased() == "https", url.host != nil else { return .discarded }
                            UIApplication.shared.open(url)
                            return .handled
                        })
                        .font(WorkspaceType.messageBody)
                        .foregroundStyle(WorkspaceColors.primaryText)
                }
            }
        }
    }

    /// Показывает сохранённый фрагмент цитаты без дополнительной загрузки.
    private func quoteCard(author: String, fragment: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(verbatim: author).font(WorkspaceType.label).foregroundStyle(WorkspaceColors.accent)
            Text(verbatim: fragment).font(WorkspaceType.messageBody).foregroundStyle(WorkspaceColors.primaryText).lineLimit(2)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(8)
        .background(outgoing ? WorkspaceColors.Chat.quoteOutgoing : WorkspaceColors.Chat.quoteIncoming,
                    in: RoundedRectangle(cornerRadius: 8))
        .overlay(alignment: .leading) { Capsule().fill(WorkspaceColors.accent).frame(width: 2) }
    }

    /// Показывает состояние исходящего сообщения, пока сервер не подтвердил его.
    private var metadata: some View {
        VStack(alignment: .trailing, spacing: 2) {
            time
            if let deliveryLabel {
                Text(deliveryLabel)
                    .font(WorkspaceType.caption)
                    .foregroundStyle(WorkspaceColors.Chat.secondaryText)
            }
        }
    }

    private var deliveryLabel: LocalizedStringKey? {
        switch row.delivery {
        case .confirmed: nil
        case .waiting: "Queued"
        case .sending: "Sending"
        case .unknown: "Checking delivery"
        case .blocked: "Sending blocked"
        case .rejected: "Message rejected"
        }
    }

    /// Показывает время в системной локали.
    @ViewBuilder
    private var time: some View {
        if let sentAt = row.sentAt {
            Text(sentAt, style: .time)
                .font(WorkspaceType.caption)
                .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                .fixedSize()
        }
    }
}

/// Сохраняет точную строку и проверенные действия для открытого меню.
private struct WorkspaceMessageMenuSelection: Identifiable {
    let id = UUID()
    let row: WorkspaceHistoryRow
    let actions: WorkspaceMessageActions
    let bubbleFrame: CGRect
    let preview: AnyView
    let showsTail: Bool
    let reply: (() -> Void)?
    let fragment: (() -> Void)?
    let forwardFragment: (() -> Void)?
    let forward: (() -> Void)?
}

/// Показывает оформленное меню поверх истории и удерживает его рядом с сообщением.
private struct WorkspaceMessageActionsOverlay: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isPresented = false
    @State private var isClosing = false

    let selection: WorkspaceMessageMenuSelection
    let pending: Set<WorkspaceMessageActions.Request>
    let perform: (WorkspaceMessageActions.Request) -> Void
    let chooseReaction: () -> Void
    let select: () -> Void
    let dismiss: () -> Void

    private let menuWidth: CGFloat = 252
    @ScaledMetric(relativeTo: .body) private var menuRowHeight: CGFloat = 44

    private var transitionAnimation: Animation? {
        reduceMotion ? nil : .spring(response: 0.30, dampingFraction: 0.84)
    }

    private var hasReactions: Bool { selection.actions.allowsReactions && !selection.actions.quickEmoji.isEmpty }

    private var rowCount: Int {
        [selection.reply != nil, selection.actions.editRequest != nil, copyText != nil, selection.actions.canCopyLink,
         selection.forward != nil, selection.forwardFragment != nil, selection.fragment != nil,
         selection.actions.deleteRequest != nil].filter { $0 }.count + 1
    }

    private var menuHeight: CGFloat { (hasReactions ? 44 : 0) + CGFloat(rowCount) * menuRowHeight }

    private var copyText: String? {
        let text = selection.row.renderBody ?? selection.row.quote?.answer ?? selection.row.body
        return text.isEmpty ? nil : text
    }

    var body: some View {
        GeometryReader { geometry in
            let host = CGRect(origin: .zero, size: geometry.size)
            let top: CGFloat = 8
            let bottom = host.maxY - 8
            let visibleMenuHeight = min(menuHeight, max(44, host.height - 16))
            let above = selection.bubbleFrame.minY - visibleMenuHeight - 4
            let preferredY = above >= top
                ? above + visibleMenuHeight / 2
                : selection.bubbleFrame.maxY + 4 + visibleMenuHeight / 2
            let menuY = min(max(preferredY, top + visibleMenuHeight / 2), bottom - visibleMenuHeight / 2)
            let menuX = min(max(selection.bubbleFrame.midX, menuWidth / 2 + 8), host.maxX - menuWidth / 2 - 8)

            ZStack(alignment: .topLeading) {
                Color.black.opacity(0.35)
                    .opacity(isPresented ? 1 : 0)
                    .onTapGesture { close() }
                    .accessibilityHidden(true)

                selection.preview
                    .frame(width: selection.bubbleFrame.width, height: selection.bubbleFrame.height)
                    .position(x: selection.bubbleFrame.midX, y: selection.bubbleFrame.midY)
                    .scaleEffect(isPresented ? 1.045 : 1)
                    .offset(y: isPresented ? -5 : 0)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)

                ScrollView(.vertical) { menu }
                    .scrollIndicators(.hidden)
                    .frame(width: menuWidth, height: visibleMenuHeight)
                    .position(x: menuX, y: menuY)
                    .opacity(isPresented ? 1 : 0)
                    .scaleEffect(isPresented ? 1 : 0.94)
                    .offset(y: isPresented ? 0 : 8)
                    .accessibilityElement(children: .contain)
                    .accessibilityIdentifier("workspace.history.message-actions")
                    .accessibilityAddTraits(.isModal)
                    .accessibilityAction(.escape) { close() }
            }
            .frame(width: geometry.size.width, height: geometry.size.height)
            .animation(transitionAnimation, value: isPresented)
            .onAppear {
                isClosing = false
                withAnimation(transitionAnimation) { isPresented = true }
            }
        }
    }

    /// Расставляет только те команды, для которых у текущего сообщения есть обработчик.
    private var menu: some View {
        VStack(spacing: 0) {
            if hasReactions { reactionRow }
            if let reply = selection.reply {
                row("Reply with quote", icon: "arrowshape.turn.up.left", id: "workspace.history.reply", action: reply)
            }
            if let fragment = selection.fragment {
                row("Quote selected text", icon: "text.quote", id: "workspace.history.quote-fragment", action: fragment)
            }
            if let request = selection.actions.editRequest {
                row("Edit", icon: "pencil", id: "workspace.history.edit") { perform(request) }
                    .disabled(pending.contains(request))
            }
            if let copyText {
                row("Copy text", icon: "doc.on.doc", id: "workspace.history.copy-text") {
                    UIPasteboard.general.string = copyText
                }
            }
            if selection.actions.canCopyLink {
                let request = WorkspaceMessageActions.Request(target: selection.actions.target, action: .copyLink)
                row("Copy link", icon: "link", id: "workspace.history.copy-link") { perform(request) }
            }
            if let forwardFragment = selection.forwardFragment {
                row("Forward selected text", icon: "text.quote", id: "workspace.history.forward-fragment", action: forwardFragment)
            }
            if let forward = selection.forward {
                row("Forward", icon: "arrowshape.turn.up.right", id: "workspace.history.forward", action: forward)
            }
            if let request = selection.actions.deleteRequest {
                row("Delete", icon: "trash", id: "workspace.history.delete") { perform(request) }
                    .disabled(pending.contains(request))
            }
            row("Select", icon: "checkmark.circle", id: "workspace.history.select", action: select)
        }
        .frame(width: menuWidth)
        .background(Color(red: 0x33 / 255, green: 0x33 / 255, blue: 0x33 / 255))
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
    }

    /// Показывает быстрые реакции Core и кнопку открытия полного каталога.
    private var reactionRow: some View {
        HStack(spacing: 12) {
            ForEach(selection.actions.quickEmoji.prefix(5)) { emoji in
                if let request = selection.actions.toggle(emoji) {
                    Button {
                        perform(request)
                        close()
                    } label: {
                        Text(emoji.glyph).font(.system(size: 28)).frame(width: 28, height: 44)
                    }
                    .buttonStyle(.plain)
                    .disabled(selection.actions.isReactionPending(emoji.id, in: pending))
                    .accessibilityLabel(Text(emoji.name))
                    .accessibilityHint(
                        request.action == .reaction(emojiID: emoji.id, add: false)
                            ? Text("Remove reaction") : Text("Add reaction")
                    )
                    .accessibilityAddTraits(
                        request.action == .reaction(emojiID: emoji.id, add: false) ? .isSelected : []
                    )
                }
            }
            Button {
                close { chooseReaction() }
            } label: {
                Image(systemName: "plus")
                    .font(.system(size: 22, weight: .light))
                    .foregroundStyle(Color(red: 0x70 / 255, green: 0x70 / 255, blue: 0x70 / 255))
                    .frame(width: 28, height: 44)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(Text("More reactions"))
        }
        .padding(.horizontal, 12)
        .frame(height: 44)
    }

    /// Создаёт строку действия с размером и расположением из макета.
    private func row(
        _ key: LocalizedStringKey,
        icon: String,
        id: String,
        action: @escaping () -> Void
    ) -> some View {
        Button {
            close(completion: action)
        } label: {
            HStack(spacing: 12) {
                Image(systemName: icon)
                    .font(.system(size: 22, weight: .regular))
                    .foregroundStyle(Color(red: 0x70 / 255, green: 0x70 / 255, blue: 0x70 / 255))
                    .frame(width: 28, height: 28)
                Text(key)
                    .font(.custom("Inter-Regular", size: 14, relativeTo: .body))
                    .foregroundStyle(.white)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12)
            .frame(minHeight: max(44, menuRowHeight))
            .contentShape(Rectangle())
        }
        .buttonStyle(WorkspaceMessageMenuButtonStyle())
        .accessibilityIdentifier(id)
    }

    /// Закрывает меню тем же переходом, а затем выполняет выбранную команду.
    private func close(completion: @escaping () -> Void = {}) {
        guard !isClosing else { return }
        isClosing = true
        withAnimation(transitionAnimation, completionCriteria: .logicallyComplete) {
            isPresented = false
        } completion: {
            dismiss()
            completion()
        }
    }
}

/// Подсвечивает строку по нажатию так же, как пример состояния Figma.
private struct WorkspaceMessageMenuButtonStyle: ButtonStyle {
    /// Рисует короткую подсветку, не меняя размеры строки.
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(configuration.isPressed ? Color(red: 0x4B / 255, green: 0x4B / 255, blue: 0x4B / 255) : .clear,
                        in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

/// Рисует небольшой хвост пузыря по вектору из мобильного макета.
private struct WorkspaceHistoryBubbleTail: Shape {
    /// Ширина хвоста в точках.
    static let width: CGFloat = 8
    /// Высота хвоста в точках.
    static let height: CGFloat = 12
    /// Насколько хвост заходит внутрь пузыря.
    static let overlap: CGFloat = 7.42

    let outgoing: Bool

    /// Строит зеркальный контур хвоста размером 8×12 pt.
    func path(in rect: CGRect) -> Path {
        var path = Path()
        let point: (CGFloat, CGFloat) -> CGPoint = { x, y in
            CGPoint(x: rect.minX + x * rect.width / 8, y: rect.minY + y * rect.height / 12)
        }
        if outgoing {
            path.move(to: point(6.63069, 9.29387))
            path.addCurve(to: point(0.963161, 2.80058), control1: point(3.96701, 7.95137), control2: point(1.93325, 5.62129))
            path.addLine(to: point(0, 0))
            path.addLine(to: point(0, 12))
            path.addLine(to: point(5.9873, 12))
            path.addCurve(to: point(6.63069, 9.29387), control1: point(7.49332, 12), control2: point(7.97556, 9.97168))
        } else {
            path.move(to: point(0.788251, 9.29387))
            path.addCurve(to: point(6.45578, 2.80058), control1: point(3.45194, 7.95137), control2: point(5.4857, 5.62129))
            path.addLine(to: point(7.41895, 0))
            path.addLine(to: point(7.41895, 12))
            path.addLine(to: point(1.43165, 12))
            path.addCurve(to: point(0.788251, 9.29387), control1: point(-0.0743742, 12), control2: point(-0.556617, 9.97168))
        }
        path.closeSubpath()
        return path
    }
}

/// Даёт системному превью тот же внешний контур, что виден у сообщения.
private struct WorkspaceHistoryBubbleContextShape: Shape {
    let outgoing: Bool
    let showsTail: Bool

    /// Собирает путь фона и хвоста в единый контур для системного превью.
    func path(in rect: CGRect) -> Path {
        // Полоса для хвоста остаётся и у сообщений без хвоста, чтобы края совпадали.
        let bodyRect = CGRect(
            x: outgoing ? 0 : WorkspaceHistoryBubbleTail.width,
            y: 0,
            width: rect.width - WorkspaceHistoryBubbleTail.width,
            height: rect.height
        )
        guard showsTail else {
            return RoundedRectangle(cornerRadius: WorkspaceMetrics.Chat.cornerRadius).path(in: bodyRect)
        }
        var path = UnevenRoundedRectangle(
            topLeadingRadius: WorkspaceMetrics.Chat.cornerRadius,
            bottomLeadingRadius: outgoing ? WorkspaceMetrics.Chat.cornerRadius : 0,
            bottomTrailingRadius: outgoing ? 0 : WorkspaceMetrics.Chat.cornerRadius,
            topTrailingRadius: WorkspaceMetrics.Chat.cornerRadius
        ).path(in: bodyRect)
        path.addPath(WorkspaceHistoryBubbleTail(outgoing: outgoing).path(in: CGRect(
            x: outgoing ? bodyRect.maxX + WorkspaceHistoryBubbleTail.overlap - WorkspaceHistoryBubbleTail.width : bodyRect.minX + WorkspaceHistoryBubbleTail.width - 2 * WorkspaceHistoryBubbleTail.overlap,
            y: bodyRect.maxY - WorkspaceHistoryBubbleTail.height,
            width: WorkspaceHistoryBubbleTail.width,
            height: WorkspaceHistoryBubbleTail.height
        )))
        return path
    }
}

/// Доступный только в рамках подписки источник страниц и проверенных копий.
struct WorkspaceHistoryFilesSource: Sendable {
    let list: @Sendable (Bool) async throws -> MobileFileGalleryPage
    let preview: WorkspaceReceivedAttachmentPreviewSource
}

/// Нативный список обычных файлов текущего разговора.
private struct WorkspaceHistoryFilesScreen: View {
    @Environment(\.dismiss) private var dismiss
    let route: WorkspaceHistoryRoute
    let source: WorkspaceHistoryFilesSource
    @State private var items: [MobileFileGalleryItem] = []
    @State private var hasMore = false
    @State private var loading = false
    @State private var failed = false
    @State private var started = false
    @State private var generation = UUID()
    @State private var preview: WorkspaceReceivedAttachmentPreviewModel

    init(route: WorkspaceHistoryRoute, source: WorkspaceHistoryFilesSource) {
        self.route = route
        self.source = source
        _preview = State(initialValue: .init(route: route, source: source.preview))
    }

    var body: some View {
        NavigationStack {
            List {
                ForEach(items, id: \.galleryID) { item in
                    Button {
                        preview.open(.init(route: route, messageID: item.messageId, referenceID: item.fileId))
                    } label: {
                        HStack {
                            Image(systemName: "doc")
                            VStack(alignment: .leading) {
                                Text(verbatim: item.name ?? workspaceLocalized("File"))
                                if let size = item.sizeBytes {
                                    Text(ByteCountFormatter.string(fromByteCount: Int64(clamping: size), countStyle: .file))
                                        .font(.caption).foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                }
                if loading { ProgressView() }
                if failed { Button("Try again") { Task { await load(reset: !started) } } }
                if !loading && !failed && hasMore {
                    Button("Load more") { Task { await load(reset: false) } }
                }
                if started && items.isEmpty && !loading && !failed { Text("No files yet") }
            }
            .workspaceNavigationTitle("Files")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } } }
        }
        .modifier(WorkspaceReceivedAttachmentPreviewPresentation(model: preview))
        .task { preview.setAccess(true); await load(reset: true) }
        .onDisappear { generation = UUID(); preview.setAccess(false); items = [] }
    }

    /// Применяет страницу только к текущему открытию листа.
    private func load(reset: Bool) async {
        guard !loading else { return }
        loading = true
        failed = false
        let token = generation
        do {
            let page = try await source.list(reset)
            guard generation == token, !Task.isCancelled else { return }
            if reset { items = page.items } else {
                let known = Set(items.map(\.galleryID))
                items.append(contentsOf: page.items.filter { !known.contains($0.galleryID) })
            }
            hasMore = page.hasMore
            started = true
            preview.synchronize(visibleTargets: Set(items.map {
                .init(route: route, messageID: $0.messageId, referenceID: $0.fileId)
            }))
        } catch {
            guard generation == token, !Task.isCancelled else { return }
            failed = true
        }
        loading = false
    }
}

private extension MobileFileGalleryItem {
    /// Два сообщения могут содержать один и тот же файл.
    var galleryID: String { messageId + ":" + fileId }
}

/// Показывает ключи и запросы, которые Core подтвердил для текущего канала.
private struct WorkspaceProtectedKeysScreen: View {
    @Environment(\.dismiss) private var dismiss
    let model: WorkspaceHistoryModel
    @State private var confirmation: WorkspaceProtectedChatAction?

    /// Отображает состояние панели и закрывает её системной кнопкой.
    var body: some View {
        NavigationStack {
            List {
                if let info = model.protectedInfo {
                    Section("Current key") {
                        HStack {
                            Text(verbatim: info.currentKeyId).font(.footnote.monospaced())
                            Spacer()
                            Button {
                                UIPasteboard.general.string = info.currentKeyId
                            } label: {
                                Label("Copy key ID", systemImage: "doc.on.doc")
                                    .labelStyle(.iconOnly)
                            }
                        }
                        if info.canRotate {
                            Button("Rotate key") { confirmation = .rotate(info.currentKeyId) }
                        }
                        if !info.keys.contains(where: { $0.current }) {
                            Button("Request current key") { run(.requestCurrent) }
                        }
                    }
                    requests(info)
                    Section {
                        ForEach(info.keys, id: \.id) { key in
                            VStack(alignment: .leading, spacing: 4) {
                                Text(verbatim: key.id).font(.footnote.monospaced())
                                if key.current { Text("Current key").font(.caption) }
                                if let date = key.addedAtMs {
                                    Text(Date(timeIntervalSince1970: Double(date) / 1000), style: .date)
                                        .font(.caption).foregroundStyle(.secondary)
                                }
                                Button("Delete local key", role: .destructive) {
                                    confirmation = .remove(key.id)
                                }
                                .font(.footnote)
                            }
                        }
                    } header: {
                        Text("Local keys")
                    }
                } else if model.protectedInfoFailed {
                    Text("Couldn’t load encryption keys.")
                    Button("Try again") { Task { await model.loadProtectedInfo() } }
                } else {
                    ProgressView()
                }
            }
            .disabled(model.protectedBusy)
            .overlay { if model.protectedBusy { ProgressView() } }
            .workspaceNavigationTitle("Encryption key")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } }
            }
            .confirmationDialog("Confirm key action", isPresented: Binding(
                get: { confirmation != nil },
                set: { if !$0 { confirmation = nil } }
            ), titleVisibility: .visible) {
                if let confirmation {
                    switch confirmation {
                    case .rotate:
                        Button("Rotate key") { run(confirmation) }
                    case .remove:
                        Button("Delete local key", role: .destructive) { run(confirmation) }
                    default: EmptyView()
                    }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                if case .rotate = confirmation {
                    Text("Participants may need to request the new key.")
                } else {
                    Text("This key will be removed from this device.")
                }
            }
            .alert("Couldn’t confirm key action", isPresented: Binding(
                get: { model.protectedFailed },
                set: { if !$0 { model.dismissProtectedFailure() } }
            )) {
                Button("OK", role: .cancel) { model.dismissProtectedFailure() }
            }
            .task(id: model.rows.last?.id) { await model.loadProtectedInfo() }
        }
    }

    /// Показывает проверенные запросы устройств и разрешённые ответы.
    private func requests(_ info: MobileProtectedChatInfo) -> some View {
        let pending = info.requests.filter { $0.status == .pending }
        let rejected = info.requests.filter { $0.status == .rejected }
        let grant = pending.filter(\.canGrant).map(\.id)
        return Section {
            DisclosureGroup("Incoming requests (\(pending.count))") {
                ForEach(pending, id: \.id) { request in
                    HStack {
                        VStack(alignment: .leading) {
                            Text(verbatim: request.deviceName)
                            Text(verbatim: request.authorId).font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        if request.canGrant {
                            Button { run(.respond([request.id], grant: true)) } label: {
                                Label("Grant access", systemImage: "checkmark")
                            }.labelStyle(.iconOnly)
                        }
                        if request.canReject {
                            Button { run(.respond([request.id], grant: false)) } label: {
                                Label("Reject", systemImage: "xmark")
                            }.labelStyle(.iconOnly)
                        }
                    }
                    .buttonStyle(.borderless)
                }
                if !grant.isEmpty {
                    Button("Grant all requests") { run(.respond(grant, grant: true)) }
                }
            }
            DisclosureGroup("Rejected requests (\(rejected.count))") {
                ForEach(rejected, id: \.id) { request in Text(verbatim: request.deviceName) }
            }
        }
    }

    /// Передаёт действие модели, которая повторно проверяет текущий снимок.
    private func run(_ action: WorkspaceProtectedChatAction) {
        confirmation = nil
        Task { await model.performProtected(action) }
    }
}


/// Позволяет выделить точный фрагмент обычного сообщения.
private struct WorkspaceQuoteFragmentPicker: View {
    let text: String
    var forwarding = false
    let choose: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var selection = NSRange(location: 0, length: 0)

    var body: some View {
        NavigationStack {
            WorkspaceQuoteSelectionText(text: text, selection: $selection)
                .padding()
                .navigationTitle(forwarding ? "Forward selected text" : "Quote selected text")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                    ToolbarItem(placement: .confirmationAction) {
                        Button(forwarding ? "Forward" : "Quote") {
                            let value = text as NSString
                            guard NSMaxRange(selection) <= value.length else { return }
                            choose(value.substring(with: selection))
                            dismiss()
                        }.disabled(selection.length == 0)
                    }
                }
        }
    }
}

/// Системное выделение текста без изменения оригинала.
private struct WorkspaceQuoteSelectionText: UIViewRepresentable {
    let text: String
    @Binding var selection: NSRange

    /// Создаёт доступное для выделения поле.
    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.isEditable = false
        view.isSelectable = true
        view.font = .preferredFont(forTextStyle: .body)
        view.text = text
        view.delegate = context.coordinator
        return view
    }

    /// Обновляет привязку выделения.
    func updateUIView(_ uiView: UITextView, context: Context) {
        context.coordinator.parent = self
    }

    /// Передаёт изменения выделения в экран.
    func makeCoordinator() -> Coordinator { Coordinator(self) }

    /// Получает изменения системного выделения.
    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: WorkspaceQuoteSelectionText
        /// Связывает делегат с текущим экраном.
        init(_ parent: WorkspaceQuoteSelectionText) { self.parent = parent }
        /// Передаёт диапазон в экран.
        func textViewDidChangeSelection(_ textView: UITextView) { parent.selection = textView.selectedRange }
    }
}

/// Показывает вопросы и варианты сохранённого опроса.
struct WorkspacePollPayload {
    let questions: [Question]
    let selected: Set<String>
    let canInspect: Bool
    let canVote: Bool
    struct Question: Decodable { let uuid: String; let text: String; let options: [Option] }
    struct Option: Decodable { let uuid: String; let text: String }
    private struct Payload: Decodable {
        let results_visibility: String?
        let is_anonymous: Bool?
        let kind: String
        let questions: [Question]
        let multiple_answers: Bool?
        let allow_revote: Bool?
        let _poll_state: State?
    }
    private struct State: Decodable {
        let is_closed: Bool?
        let my_votes: [Vote]?
    }
    private struct Vote: Decodable { let option_uuids: [String]? }
    init?(json: String) {
        guard let data = json.data(using: .utf8),
              let payload = try? JSONDecoder().decode(Payload.self, from: data),
              payload.kind == "poll" else { return nil }
        let state = payload._poll_state
        let visible = payload.results_visibility == "always"
            || (payload.results_visibility == "after_vote"
                && (state?.is_closed == true || !(state?.my_votes ?? []).isEmpty))
        canInspect = payload.is_anonymous == false && visible
        questions = payload.questions
        selected = Set(payload._poll_state?.my_votes?.flatMap { $0.option_uuids ?? [] } ?? [])
        canVote = payload._poll_state?.is_closed == false && payload.multiple_answers == false
            && payload.questions.count == 1 && (selected.isEmpty || payload.allow_revote == true)
    }
}

/// Отображает доступный текст опроса в истории.
private struct WorkspacePollView: View {
    let poll: WorkspacePollPayload
    let vote: (String, String, Bool) async throws -> Void
    let voters: (String, String, String?) async throws -> ([String], String?)
    @State private var showing = false
    @State private var questionID = ""
    @State private var optionID = ""
    @State private var ids: [String] = []
    @State private var next: String?
    @State private var failed = false
    @State private var voteFailed = false

    /// Связывает отображение с командами текущей истории.
    init(poll: WorkspacePollPayload, vote: @escaping (String, String, Bool) async throws -> Void,
         voters: @escaping (String, String, String?) async throws -> ([String], String?)) {
        self.poll = poll
        self.vote = vote
        self.voters = voters
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(poll.questions.indices, id: \.self) { index in
                Text(verbatim: poll.questions[index].text).font(.headline)
                ForEach(0..<poll.questions[index].options.count, id: \.self) { option in
                    let question = poll.questions[index]
                    let answer = question.options[option]
                    Button {
                        Task {
                            do { try await vote(question.uuid, answer.uuid, !poll.selected.contains(answer.uuid)) }
                            catch { voteFailed = true }
                        }
                    } label: {
                        Label(answer.text, systemImage: poll.selected.contains(answer.uuid) ? "checkmark.circle.fill" : "circle")
                    }.disabled(!poll.canVote)
                    if poll.canInspect {
                        Button("View voters") {
                            questionID = question.uuid
                            optionID = answer.uuid
                            ids = []
                            next = nil
                            failed = false
                            showing = true
                        }
                    }
                }
            }
        }
        .alert("Couldn’t vote", isPresented: $voteFailed) { Button("OK", role: .cancel) {} }
        .sheet(isPresented: $showing) {
            NavigationStack {
                List {
                    ForEach(ids, id: \.self) { Text(verbatim: $0) }
                    if failed || next != nil {
                        Button(failed ? "Try again" : "Load more") { Task { await loadVoters() } }
                    }
                }
                .navigationTitle("View voters")
                .task { await loadVoters() }
            }
        }
    }

    /// Загружает следующую страницу для выбранного варианта.
    private func loadVoters() async {
        do {
            let page = try await voters(questionID, optionID, next)
            ids.append(contentsOf: page.0.filter { !ids.contains($0) })
            next = page.1
            failed = false
        } catch { failed = true }
    }
}

/// Хранит результаты разбора только для живого пузыря сообщения.
final class WorkspaceHistoryRenderCache {
    var bubbleFrame = CGRect.zero
    /// Проверяет точное содержимое строки для ключа разметки.
    private static func sameText(_ lhs: String?, _ rhs: String?) -> Bool {
        guard let lhs, let rhs else { return lhs == nil && rhs == nil }
        return lhs.utf8.elementsEqual(rhs.utf8)
    }

    private(set) var textKey: String?
    private var textValue: AttributedString?
    private(set) var pollKey: String?
    private var pollValue: WorkspacePollPayload?

    private(set) var cachingEnabled = false

    /// Сбрасывает устаревшие результаты, даже когда новая ветка не показывает текст.
    func prepare(_ row: WorkspaceHistoryRow) {
        cachingEnabled = row.protection == .plain
        let text = row.renderBody ?? row.quote?.answer ?? row.body
        if !cachingEnabled || !Self.sameText(textKey, text) {
            textKey = nil
            textValue = nil
        }
        if !cachingEnabled || !Self.sameText(pollKey, row.body) {
            pollKey = nil
            pollValue = nil
        }
    }

    /// Повторно использует разметку до изменения текста сообщения.
    func messageText(_ text: String) -> AttributedString {
        guard cachingEnabled else { return workspaceMessageText(text) }
        // prepare проверяет ключ перед отрисовкой пузыря.
        if textKey != nil, let textValue { return textValue }
        let value = workspaceMessageText(text)
        textKey = text
        textValue = value
        return value
    }

    /// Запоминает также отсутствие опроса для обычных сообщений.
    func poll(json: String) -> WorkspacePollPayload? {
        guard cachingEnabled else { return WorkspacePollPayload(json: json) }
        if pollKey != nil { return pollValue }
        let value = WorkspacePollPayload(json: json)
        pollKey = json
        pollValue = value
        return value
    }
}

/// Повторно использует неизменяемый поиск ссылок без хранения текста.
private let workspaceLinkDetector = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue)

/// Делает HTTPS-ссылки сообщения доступными системному браузеру.
func workspaceMessageText(_ text: String) -> AttributedString {
    var result = (try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(text)
    let plain = String(result.characters)
    guard let detector = workspaceLinkDetector else { return result }
    for match in detector.matches(in: plain, range: NSRange(plain.startIndex..., in: plain)) {
        guard let url = match.url, url.scheme?.lowercased() == "https",
              let range = Range(match.range, in: plain),
              let target = result.range(of: String(plain[range])) else { continue }
        result[target].link = url
    }
    return result
}
