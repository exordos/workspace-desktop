import Foundation
import Observation
import SwiftUI

/// Данные сотрудника, доступные в каталоге выбранного проекта.
struct WorkspaceDirectChatPeer: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let email: String?
}

/// Канал из каталога текущего входа.
struct WorkspaceCatalogChannel: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let archived: Bool
    let topicID: String?
}

/// Команды привязаны к владельцу и поколению, которые подтвердило приложение.
struct WorkspaceDirectChatSource: Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let load: @Sendable () async throws -> [WorkspaceDirectChatPeer]
    let open: @Sendable (String) async throws -> String
    var prepareChannel: (@Sendable (String, String) throws -> MobileChannelCreation)? = nil
    var createChannel: (@Sendable (MobileChannelCreation) async throws -> MobileCreatedChannel)? = nil
    var pendingEncrypted: (@Sendable () async throws -> [MobilePendingEncryptedChannel])? = nil
    var stageEncrypted: (@Sendable (String, String, [String]) async throws -> String)? = nil
    var createEncrypted: (@Sendable (String) async throws -> MobileCreatedChannel)? = nil
    var loadChannels: (@Sendable () async throws -> [WorkspaceCatalogChannel])? = nil
    var archiveChannel: (@Sendable (String) async throws -> Void)? = nil
    var restoreChannel: (@Sendable (String) async throws -> Void)? = nil
    var canInviteChannelMember: (@Sendable (String) async throws -> Bool)? = nil
    var addChannelMember: (@Sendable (String, String) async throws -> Void)? = nil
    var channelDetails: (@Sendable (String) async throws -> MobileChannelDetails)? = nil
    var setChannelNotifications: (@Sendable (String, MobileChannelNotificationMode) async throws -> Void)? = nil
    var removeChannelMember: (@Sendable (String, String) async throws -> Void)? = nil
    let history: @Sendable (WorkspaceHistoryRoute) -> WorkspaceHistorySource

    /// Связывает выбор и историю с одним профилем UniFFI.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        Self(
            scopeID: WorkspaceSignedInScope(context: owner, generation: generation, projectName: nil).id,
            load: {
                try await auth.loadDirectChatPeers(owner: owner, generation: generation).map {
                    WorkspaceDirectChatPeer(id: $0.id, name: $0.displayName, email: $0.email)
                }
            },
            open: { peer in
                try await auth.openDirectChatWithPeer(owner: owner, generation: generation, peerId: peer)
            },
            prepareChannel: { try auth.prepareChannelCreation(name: $0, description: $1) },
            createChannel: { try await auth.createMobileChannel(owner: owner, generation: generation, attempt: $0) },
            pendingEncrypted: { try await auth.pendingEncryptedChannels(owner: owner, generation: generation) },
            stageEncrypted: { try await auth.stageEncryptedChannel(owner: owner, generation: generation, name: $0, description: $1, members: $2) },
            createEncrypted: { try await auth.createStagedEncryptedChannel(owner: owner, generation: generation, operationId: $0) },
            loadChannels: {
                try await auth.loadMobileChannels(owner: owner, generation: generation).map {
                    WorkspaceCatalogChannel(id: $0.id, name: $0.name, archived: $0.archived, topicID: $0.topicId)
                }
            },
            archiveChannel: { try await auth.archiveMobileChannel(owner: owner, generation: generation, channelId: $0) },
            restoreChannel: { try await auth.restoreMobileChannel(owner: owner, generation: generation, channelId: $0) },
            canInviteChannelMember: { try await auth.canInviteMobileChannelMember(owner: owner, generation: generation, channelId: $0) },
            addChannelMember: { try await auth.addMobileChannelMember(owner: owner, generation: generation, channelId: $0, peerId: $1) },
            channelDetails: { try await auth.mobileChannelDetails(owner: owner, generation: generation, channelId: $0) },
            setChannelNotifications: { try await auth.setMobileChannelNotifications(owner: owner, generation: generation, channelId: $0, mode: $1) },
            removeChannelMember: { try await auth.removeMobileChannelMember(owner: owner, generation: generation, channelId: $0, bindingId: $1) },
            history: { .live(auth: auth, owner: owner, route: $0) }
        )
    }
}

extension EnvironmentValues {
    @Entry var workspaceDirectChatSource: WorkspaceDirectChatSource? = nil
}

/// Поиск по загруженному каталогу и одна команда открытия за раз.
@MainActor
@Observable
final class WorkspaceDirectChatSearchModel {
    enum DirectoryState: Equatable {
        case loading
        case ready
        case rejected
        case failed
        case staleSession
    }

    struct Selection: Equatable {
        let id = UUID()
        let peer: WorkspaceDirectChatPeer
    }

    struct OpenFailure {
        let peer: WorkspaceDirectChatPeer
        let error: MobileDirectChatError
    }

    let scopeID: WorkspaceSignedInScope.ID
    private let source: WorkspaceDirectChatSource
    private var peers: [WorkspaceDirectChatPeer] = []
    private var active = true
    private(set) var directory = DirectoryState.loading
    private(set) var directoryAttempt = UUID()
    private(set) var chosenPeer: WorkspaceDirectChatPeer?
    private(set) var selection: Selection?
    private(set) var openFailure: OpenFailure?
    var query = "" {
        didSet {
            if let chosenPeer, !results.contains(chosenPeer) {
                self.chosenPeer = nil
            }
            if let openFailure, !results.contains(openFailure.peer) {
                self.openFailure = nil
            }
        }
    }

    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceDirectChatSource) {
        self.scopeID = scopeID
        self.source = source
    }

    /// Повторяет поиск по имени и адресу из Desktop, включая пустой запрос.
    var results: [WorkspaceDirectChatPeer] {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !term.isEmpty else { return peers }
        return peers.filter { peer in
            peer.name.lowercased().contains(term) || peer.email?.lowercased().contains(term) == true
        }
    }

    /// Публикует только результат последней загрузки того же экрана.
    func load(attempt: UUID) async {
        guard active, attempt == directoryAttempt, !Task.isCancelled else { return }
        guard scopeID == source.scopeID else {
            directory = .staleSession
            return
        }
        do {
            let peers = try await source.load()
            guard active, attempt == directoryAttempt, !Task.isCancelled else { return }
            self.peers = peers
            directory = .ready
        } catch {
            guard active, attempt == directoryAttempt, !Task.isCancelled else { return }
            switch error as? MobileDirectChatError {
            case .StaleSession: directory = .staleSession
            case .Rejected: directory = .rejected
            default: directory = .failed
            }
        }
    }

    /// Меняет ключ задачи, чтобы загрузка могла стартовать заново.
    func retryDirectory() {
        guard active, directory == .failed else { return }
        directory = .loading
        directoryAttempt = UUID()
    }

    /// Сохраняет выбор видимой строки, пока команда открытия свободна.
    func choose(_ peer: WorkspaceDirectChatPeer) {
        guard active, directory == .ready, selection == nil, results.contains(peer) else { return }
        chosenPeer = peer
        openFailure = nil
    }

    /// Блокирует второе нажатие, пока первая команда ждёт ответ.
    func startChat() {
        guard active, directory == .ready, selection == nil, scopeID == source.scopeID,
              let chosenPeer, results.contains(chosenPeer) else { return }
        openFailure = nil
        selection = Selection(peer: chosenPeer)
    }

    /// Повторяет открытие для той же пары только после временного сбоя.
    func retryOpen() {
        guard let openFailure, openFailure.error == .Unavailable, openFailure.peer == chosenPeer else { return }
        startChat()
    }

    /// Собирает стандартный маршрут истории только для действующей попытки.
    func open(_ request: Selection) async -> WorkspaceChatDestination? {
        guard request == selection, !Task.isCancelled else { return nil }
        do {
            let chatID = try await source.open(request.peer.id)
            guard request == selection, !Task.isCancelled else { return nil }
            return WorkspaceChatDestination(
                route: .init(scopeID: scopeID, chatID: .init(rawValue: chatID)),
                title: request.peer.name
            )
        } catch {
            guard request == selection, !Task.isCancelled else { return nil }
            selection = nil
            let failure = error as? MobileDirectChatError ?? .Unavailable
            if failure == .StaleSession {
                peers = []
                directory = .staleSession
            } else if results.contains(request.peer) {
                openFailure = OpenFailure(peer: request.peer, error: failure)
                if failure == .Rejected, chosenPeer == request.peer {
                    chosenPeer = nil
                }
            }
            return nil
        }
    }

    /// Отзывает поздние ответы, когда экран закрыт или принадлежит прошлому входу.
    func cancel() {
        active = false
        selection = nil
    }
}

/// Системный лист выбора использует строки и состояния текущего Messenger.
private struct WorkspaceDirectChatSearchScreen: View {
    @Environment(\.dismiss) private var dismiss
    @State private var model: WorkspaceDirectChatSearchModel
    let onOpen: (WorkspaceChatDestination) -> Void

    /// Держит модель на всё время жизни одного листа.
    init(model: WorkspaceDirectChatSearchModel, onOpen: @escaping (WorkspaceChatDestination) -> Void) {
        _model = State(initialValue: model)
        self.onOpen = onOpen
    }

    var body: some View {
        @Bindable var model = model
        let attempt = model.directoryAttempt
        let selection = model.selection
        NavigationStack {
            ScrollView {
                if let status {
                    WorkspaceScreenStatus(state: status)
                }
                if model.directory == .ready {
                    LazyVStack(spacing: 0) {
                        ForEach(model.results, content: peerRow)
                    }
                    .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
                }
            }
            .background { WorkspaceColors.background.ignoresSafeArea() }
            .workspaceNavigationTitle("Start chat")
            .navigationBarTitleDisplayMode(.inline)
            .searchable(
                text: $model.query,
                placement: .navigationBarDrawer(displayMode: .always),
                prompt: "Search by name or email"
            )
            .safeAreaInset(edge: .bottom) {
                if model.directory == .ready {
                    Button {
                        model.startChat()
                    } label: {
                        Text("Start chat")
                            .frame(maxWidth: .infinity, minHeight: 34)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(model.chosenPeer == nil || model.selection != nil)
                    .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
                    .padding(.vertical, 8)
                    .background { WorkspaceColors.background }
                }
            }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        model.cancel()
                        dismiss()
                    }
                }
            }
        }
        .interactiveDismissDisabled(selection != nil)
        .task(id: attempt) { await model.load(attempt: attempt) }
        .task(id: selection?.id) {
            guard let selection, let destination = await model.open(selection), !Task.isCancelled else { return }
            onOpen(destination)
        }
        .onDisappear { model.cancel() }
    }

    /// Показывает ошибку команды отдельно от пустого результата поиска.
    private var status: WorkspaceScreenStatus.State? {
        switch model.directory {
        case .loading:
            return .loading(title: workspaceLocalized("Loading people"))
        case .staleSession:
            return .empty(title: workspaceLocalized("This session is no longer available"), message: nil)
        case .rejected:
            return .empty(title: workspaceLocalized("Couldn’t load people"), message: nil)
        case .failed:
            return .error(
                title: workspaceLocalized("Couldn’t load people"),
                message: nil,
                retryTitle: workspaceLocalized("Try again"),
                retry: model.retryDirectory
            )
        case .ready:
            break
        }
        if let failure = model.openFailure {
            switch failure.error {
            case .Archived:
                return .empty(title: workspaceLocalized("This chat is archived"), message: nil)
            case .Unavailable:
                return .error(
                    title: workspaceLocalized("Couldn’t open chat"),
                    message: nil,
                    retryTitle: workspaceLocalized("Try again"),
                    retry: model.retryOpen
                )
            case .Rejected, .StaleSession:
                return .empty(title: workspaceLocalized("Couldn’t open chat"), message: nil)
            }
        }
        guard model.results.isEmpty else { return nil }
        return .empty(title: workspaceLocalized("No people found"), message: nil)
    }

    /// Выбор профиля показывает прогресс в нажатой строке.
    private func peerRow(_ peer: WorkspaceDirectChatPeer) -> some View {
        Button {
            model.choose(peer)
        } label: {
            WorkspaceChatRow(title: peer.name, preview: peer.email, time: nil) {
                if model.selection?.peer.id == peer.id {
                    ProgressView()
                } else {
                    if model.chosenPeer?.id == peer.id {
                        Image(systemName: "checkmark")
                    } else {
                        WorkspaceCatalogAvatar(title: peer.name, userID: peer.id)
                    }
                }
            }
        }
        .accessibilityValue(model.selection?.peer.id == peer.id ? Text("Opening chat") : Text(""))
        .accessibilityAddTraits(model.chosenPeer?.id == peer.id ? .isSelected : [])
        .workspaceChatRowStyle()
        .disabled(model.selection != nil)
    }
}

/// Публикует выбор из листа в стеке Messenger после закрытия листа.
private struct WorkspaceDirectChatSearchEntry: ViewModifier {
    @Environment(\.workspaceDirectChatSource) private var source
    @State private var searchPresented = false
    @State private var channelPresented = false
    @State private var encryptedPresented = false
    @State private var encryptedDraft = WorkspaceEncryptedChannelDraft()
    @State private var catalogPresented = false
    @State private var channelDraft = WorkspaceChannelCreationDraft()
    @State private var pendingDestination: WorkspaceChatDestination?
    @State private var destination: WorkspaceChatDestination?
    let scopeID: WorkspaceSignedInScope.ID

    /// Начинает без открытого поиска и ожидающих переходов.
    init(scopeID: WorkspaceSignedInScope.ID) {
        self.scopeID = scopeID
    }

    func body(content: Content) -> some View {
        content
            .toolbar {
                if source?.scopeID == scopeID {
                    ToolbarItem(placement: .topBarTrailing) {
                        Menu {
                            if source?.loadChannels != nil { Button("Channels") { catalogPresented = true } }
                            Button("New chat") { searchPresented = true }
                            if source?.prepareChannel != nil { Button("New channel") { channelPresented = true } }
                            if source?.stageEncrypted != nil { Button("New encrypted channel") { encryptedPresented = true } }
                        } label: {
                            Label("New conversation", systemImage: "square.and.pencil")
                        }
                    }
                }
            }
            .sheet(isPresented: $searchPresented, onDismiss: openPendingDestination) {
                if let source, source.scopeID == scopeID {
                    WorkspaceDirectChatSearchScreen(model: .init(scopeID: scopeID, source: source)) { result in
                        guard searchPresented, result.route.scopeID == scopeID else { return }
                        pendingDestination = result
                        searchPresented = false
                    }
                }
            }
            .sheet(isPresented: $catalogPresented, onDismiss: openPendingDestination) {
                if let source, source.scopeID == scopeID {
                    WorkspaceChannelCatalogScreen(source: source) { result in
                        guard catalogPresented, result.route.scopeID == scopeID else { return }
                        pendingDestination = result
                        catalogPresented = false
                    }
                }
            }
            .sheet(isPresented: $channelPresented, onDismiss: openPendingDestination) {
                if let source, source.scopeID == scopeID {
                    WorkspaceChannelCreationScreen(source: source, draft: channelDraft) { result in
                        guard channelPresented, result.route.scopeID == scopeID else { return }
                        pendingDestination = result
                        channelPresented = false
                    }
                }
            }
            .sheet(isPresented: $encryptedPresented, onDismiss: openPendingDestination) {
                if let source, source.scopeID == scopeID {
                    WorkspaceEncryptedChannelScreen(source: source, draft: encryptedDraft) { result in
                        guard encryptedPresented, result.route.scopeID == scopeID else { return }
                        pendingDestination = result
                        encryptedPresented = false
                    }
                }
            }
            .navigationDestination(item: $destination) { selected in
                if let source, source.scopeID == scopeID, selected.route.scopeID == scopeID {
                    selected.historyScreen(source: source.history)
                }
            }
    }

    /// Пропускает переход, если за время закрытия листа изменился вход.
    private func openPendingDestination() {
        defer { pendingDestination = nil }
        guard source?.scopeID == scopeID, pendingDestination?.route.scopeID == scopeID else { return }
        destination = pendingDestination
    }
}

extension View {
    /// Добавляет действие нового чата к корню каталога одного входа.
    func workspaceDirectChatSearch(scopeID: WorkspaceSignedInScope.ID) -> some View {
        modifier(WorkspaceDirectChatSearchEntry(scopeID: scopeID))
            .id(scopeID)
    }
}

/// Сохраняет одну неоднозначную попытку при повторном открытии формы.
@MainActor
@Observable
private final class WorkspaceChannelCreationDraft {
    var attempt: MobileChannelCreation?
    var name = ""
    var description = ""
}

/// Создаёт обычный канал и сохраняет одну попытку для повтора после сбоя.
private struct WorkspaceChannelCreationScreen: View {
    @Environment(\.dismiss) private var dismiss
    let source: WorkspaceDirectChatSource
    let draft: WorkspaceChannelCreationDraft
    let onOpen: (WorkspaceChatDestination) -> Void
    @State private var name = ""
    @State private var description = ""
    @State private var request: UUID?
    @State private var failure: MobileDirectChatError?
    @State private var active = true

    var body: some View {
        NavigationStack {
            Form {
                TextField("Channel name", text: $name)
                TextField("Description (optional)", text: $description, axis: .vertical)
                if let failure {
                    Text(failure == .StaleSession ? "This session is no longer available" : failure == .Rejected ? "The request to create the channel was rejected." : "Couldn’t create channel. Try again.")
                        .foregroundStyle(.secondary)
                }
            }
            .disabled(request != nil || failure == .StaleSession)
            .workspaceNavigationTitle("New channel")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { active = false; dismiss() }.disabled(request != nil) }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Create") { start() }
                        .disabled(request != nil || failure == .StaleSession || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .overlay { if request != nil { ProgressView() } }
        }
        .interactiveDismissDisabled(request != nil)
        .task(id: request) {
            guard let request, let attempt = draft.attempt, let createChannel = source.createChannel else { return }
            do {
                let result = try await createChannel(attempt)
                guard active, self.request == request, !Task.isCancelled else { return }
                guard let streamID = UUID(uuidString: result.streamId), let topicID = UUID(uuidString: result.topicId) else {
                    failure = .Unavailable
                    self.request = nil
                    return
                }
                draft.attempt = nil
                onOpen(WorkspaceChatDestination(route: .init(scopeID: source.scopeID, streamID: streamID, topicID: topicID), title: draft.name))
            } catch {
                guard active, self.request == request, !Task.isCancelled else { return }
                failure = error as? MobileDirectChatError ?? .Unavailable
                self.request = nil
            }
        }
        .onAppear { name = draft.name; description = draft.description }
        .onDisappear { active = false }
    }

    /// Создаёт новый UUID только при изменении полей формы.
    private func start() {
        guard request == nil else { return }
        do {
            let normalizedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
            let normalizedDescription = description.trimmingCharacters(in: .whitespacesAndNewlines)
            if draft.attempt == nil || normalizedName != draft.name || normalizedDescription != draft.description {
                guard let prepareChannel = source.prepareChannel else { return }
                draft.attempt = try prepareChannel(normalizedName, normalizedDescription)
                draft.name = normalizedName
                draft.description = normalizedDescription
            }
            failure = nil
            request = UUID()
        } catch {
            failure = error as? MobileDirectChatError ?? .Rejected
        }
    }
}

/// Каталог каналов показывает подтверждённый снимок и повторяет загрузку после действия.
private struct WorkspaceChannelCatalogScreen: View {
    @Environment(\.dismiss) private var dismiss
    let source: WorkspaceDirectChatSource
    let onOpen: (WorkspaceChatDestination) -> Void
    @State private var channels: [WorkspaceCatalogChannel] = []
    @State private var loading = true
    @State private var failure: MobileDirectChatError?
    @State private var confirmation: WorkspaceCatalogChannel?
    @State private var detailsChannel: WorkspaceCatalogChannel?
    @State private var busy = false
    @State private var active = true
    @State private var request = UUID()

    var body: some View {
        NavigationStack {
            List {
                if loading { ProgressView() }
                if let failure {
                    Text(failure == .StaleSession ? "This session is no longer available" : "Couldn’t load channels. Try again.")
                    if failure != .StaleSession { Button("Try again") { request = UUID() } }
                }
                if !loading && failure == nil && channels.isEmpty { Text("No channels") }
                ForEach([false, true], id: \.self) { archived in
                    Section(archived ? "Archived" : "Active") {
                        ForEach(channels.filter { $0.archived == archived }) { channel in
                            HStack {
                                Button(channel.name) {
                                    guard !channel.archived, let stream = UUID(uuidString: channel.id), let topic = channel.topicID.flatMap(UUID.init(uuidString:)) else { return }
                                    onOpen(.init(route: .init(scopeID: source.scopeID, streamID: stream, topicID: topic), title: channel.name))
                                }
                                .buttonStyle(.borderless)
                                .accessibilityIdentifier("channel.open.\(channel.id)")
                                .disabled(channel.archived || channel.topicID == nil || busy)
                                Spacer()
                                if !channel.archived && source.canInviteChannelMember != nil {
                                    Button("Details") { detailsChannel = channel }
                                        .buttonStyle(.borderless)
                                        .accessibilityIdentifier("channel.details.\(channel.id)")
                                        .disabled(busy || failure == .StaleSession)
                                }
                                Button(channel.archived ? "Restore" : "Archive") { confirmation = channel }
                                    .buttonStyle(.borderless)
                                    .accessibilityIdentifier("channel.status.\(channel.id)")
                                    .disabled(busy || failure == .StaleSession)
                            }
                        }
                    }
                }
            }
            .workspaceNavigationTitle("Channels")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Close") { active = false; dismiss() } } }
        }
        .sheet(item: $detailsChannel, onDismiss: { request = UUID() }) { channel in
            WorkspaceChannelDetailsScreen(source: source, channel: channel)
        }
        .interactiveDismissDisabled(busy)
        .task(id: request) { await load() }
        .confirmationDialog("Change channel status?", isPresented: Binding(
            get: { confirmation != nil }, set: { if !$0 { confirmation = nil } }
        ), titleVisibility: .visible, presenting: confirmation) { channel in
            Button(channel.archived ? "Restore" : "Archive", role: channel.archived ? nil : .destructive) {
                Task { await change(channel) }
            }
        }
        .onDisappear { active = false }
    }

    /// Не показывает поздний результат закрытого листа.
    private func load() async {
        guard let loadChannels = source.loadChannels else { return }
        let current = request
        loading = true
        failure = nil
        do {
            let result = try await loadChannels()
            guard active, current == request, !Task.isCancelled else { return }
            channels = result
        } catch {
            guard active, current == request, !Task.isCancelled else { return }
            channels = []
            failure = error as? MobileDirectChatError ?? .Unavailable
        }
        loading = false
    }

    /// После команды перечитывает каталог, включая неоднозначный сетевой исход.
    private func change(_ channel: WorkspaceCatalogChannel) async {
        guard !busy else { return }
        busy = true
        do {
            if channel.archived { try await source.restoreChannel?(channel.id) }
            else { try await source.archiveChannel?(channel.id) }
            guard active else { return }
            busy = false
            request = UUID()
        } catch {
            guard active else { return }
            busy = false
            failure = error as? MobileDirectChatError ?? .Unavailable
            channels = []
        }
    }
}

/// Показывает сведения обычного канала и выполняет разрешённые действия.
struct WorkspaceChannelDetailsScreen: View {
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.dismiss) private var dismiss
    let source: WorkspaceDirectChatSource
    let channel: WorkspaceCatalogChannel
    @State private var details: MobileChannelDetails?
    @State private var failure: MobileDirectChatError?
    @State private var attempt = UUID()
    @State private var busy = false
    @State private var showingInvite = false
    @State private var removal: MobileChannelMember?
    @State private var active = true

    private func title(_ mode: MobileChannelNotificationMode) -> String {
        switch mode {
        case .allMessages: workspaceLocalized("All messages")
        case .mentionsOnly: workspaceLocalized("Mentions only")
        case .muted: workspaceLocalized("Muted")
        }
    }

    /// Переводит известную роль участника для экрана.
    private func roleTitle(_ role: String) -> String {
        switch role {
        case "Guest": workspaceLocalized("Guest")
        case "Member": workspaceLocalized("Member")
        case "Moderator": workspaceLocalized("Moderator")
        case "Administrator": workspaceLocalized("Administrator")
        case "Owner": workspaceLocalized("Owner")
        default: workspaceLocalized("Unknown role")
        }
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    if let failure {
                        if failure == .Rejected {
                            Text("Channel details are unavailable for this conversation.")
                        } else {
                            Text(failure == .StaleSession ? "This session is no longer available" : "Couldn’t load channel details. Try again.")
                            if failure != .StaleSession { Button("Try again") { attempt = UUID() } }
                        }
                    }
                    if let details {
                        HStack(alignment: .top, spacing: 12) {
                            Text(verbatim: String(details.name.prefix(1)).uppercased())
                                .font(.title.weight(.medium))
                                .frame(width: 56, height: 56)
                                .background(WorkspaceColors.Chat.rowFill, in: RoundedRectangle(cornerRadius: 16))
                            VStack(alignment: .leading, spacing: 4) {
                                Text(verbatim: details.name).font(.title2.weight(.semibold))
                                Text(verbatim: workspaceLocalized("Members") + " · \(details.members.count)")
                                    .font(.subheadline).foregroundStyle(WorkspaceColors.secondaryText)
                            }
                        }
                        if let description = details.description, !description.isEmpty {
                            Text(verbatim: description).font(WorkspaceType.body)
                        }
                        VStack(alignment: .leading, spacing: 8) {
                            Text("Notifications").font(WorkspaceType.heading)
                            Picker("Notifications", selection: Binding(
                                get: { details.notificationMode },
                                set: { mode in Task { await change { guard let set = source.setChannelNotifications else { throw MobileDirectChatError.Unavailable }; try await set(channel.id, mode) } } }
                            )) {
                                ForEach([MobileChannelNotificationMode.allMessages, .mentionsOnly, .muted], id: \.self) { mode in
                                    Text(verbatim: title(mode)).tag(mode)
                                }
                            }.pickerStyle(.segmented)
                        }
                        VStack(alignment: .leading, spacing: 12) {
                            HStack {
                                Text("Members").font(WorkspaceType.heading)
                                Spacer()
                                if details.canAddMembers {
                                    Button("Invite") { showingInvite = true }
                                        .accessibilityIdentifier("channel.invite.\(channel.id)")
                                }
                            }
                            ForEach(details.members, id: \.bindingId) { member in
                                HStack(spacing: 12) {
                                    Text(verbatim: member.name.map { String($0.prefix(1)).uppercased() } ?? "?")
                                        .frame(width: 40, height: 40)
                                        .background(WorkspaceColors.Chat.rowFill, in: Circle())
                                    VStack(alignment: .leading) {
                                        Text(verbatim: member.name ?? workspaceLocalized("Unknown member"))
                                        Text(verbatim: roleTitle(member.role)).font(.caption).foregroundStyle(WorkspaceColors.secondaryText)
                                    }
                                    Spacer()
                                    if member.canRemove && !member.isSelf {
                                        Button("Remove", role: .destructive) { removal = member }
                                    }
                                }
                            }
                        }
                    } else if failure == nil { ProgressView() }
                }
                .foregroundStyle(WorkspaceColors.primaryText)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding()
            }
            .background(WorkspaceColors.background)
            .disabled(busy)
            .navigationTitle(details?.name ?? channel.name)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Close") { active = false; dismiss() } } }
        }
        .sheet(isPresented: $showingInvite, onDismiss: { attempt = UUID() }) {
            WorkspaceChannelInviteScreen(source: source, channel: channel)
        }
        .confirmationDialog("Remove this member?", isPresented: Binding(
            get: { removal != nil }, set: { if !$0 { removal = nil } }
        ), titleVisibility: .visible, presenting: removal) { member in
            Button("Remove", role: .destructive) {
                Task { await change { guard let remove = source.removeChannelMember else { throw MobileDirectChatError.Unavailable }; try await remove(channel.id, member.bindingId) } }
            }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active && !busy { attempt = UUID() }
        }
        .task(id: attempt) { await load() }
        .onDisappear { active = false }
    }

    /// Перечитывает подтверждённый снимок после открытия и команд.
    private func load() async {
        failure = nil
        do {
            guard let read = source.channelDetails else { throw MobileDirectChatError.Unavailable }
            let result = try await read(channel.id)
            guard active, !Task.isCancelled else { return }
            details = result
        } catch {
            guard active, !Task.isCancelled else { return }
            details = nil
            failure = error as? MobileDirectChatError ?? .Unavailable
        }
    }

    /// Блокирует повторную команду и обновляет снимок даже при сетевом сбое.
    private func change(_ operation: () async throws -> Void) async {
        guard active, !busy else { return }
        busy = true
        do {
            try await operation()
            guard active else { return }
            busy = false
            attempt = UUID()
        } catch {
            guard active else { return }
            busy = false
            details = nil
            failure = error as? MobileDirectChatError ?? .Unavailable
        }
    }
}

/// Выбирает одного сотрудника в контексте открытого канала и входа.
private struct WorkspaceChannelInviteScreen: View {
    @Environment(\.dismiss) private var dismiss
    let source: WorkspaceDirectChatSource
    let channel: WorkspaceCatalogChannel
    @State private var peers: [WorkspaceDirectChatPeer] = []
    @State private var query = ""
    @State private var selected: WorkspaceDirectChatPeer?
    @State private var loading = true
    @State private var busy = false
    @State private var failure: MobileDirectChatError?
    @State private var attempt = UUID()
    @State private var active = true

    private var results: [WorkspaceDirectChatPeer] {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !term.isEmpty else { return peers }
        return peers.filter { $0.name.lowercased().contains(term) || $0.email?.lowercased().contains(term) == true }
    }

    var body: some View {
        NavigationStack {
            List {
                if loading { ProgressView() }
                if let failure {
                    Text(failure == .StaleSession ? "This session is no longer available" : failure == .Rejected ? "Couldn’t invite this person." : "Couldn’t load or invite people. Try again.")
                    if failure == .Unavailable && peers.isEmpty { Button("Try again") { attempt = UUID() } }
                }
                if !loading && failure == nil && results.isEmpty { Text("No people found") }
                ForEach(results) { peer in
                    Button { selected = peer; failure = nil } label: {
                        HStack {
                            VStack(alignment: .leading) {
                                Text(peer.name)
                                if let email = peer.email { Text(email).font(.caption).foregroundStyle(.secondary) }
                            }
                            Spacer()
                            if selected?.id == peer.id { Image(systemName: "checkmark") }
                        }
                    }.disabled(busy)
                }
            }
            .searchable(text: $query, prompt: "Search by name or email")
            .navigationTitle(channel.name)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { active = false; dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Invite") { Task { await invite() } }
                        .disabled(selected == nil || busy || failure == .StaleSession)
                }
            }
            .overlay { if busy { ProgressView() } }
        }
        .task(id: attempt) {
            loading = true
            failure = nil
            do {
                let people = try await source.load()
                guard active, !Task.isCancelled else { return }
                peers = people
            } catch {
                guard active, !Task.isCancelled else { return }
                failure = error as? MobileDirectChatError ?? .Unavailable
            }
            loading = false
        }
        .onDisappear { active = false; selected = nil }
    }

    /// Игнорирует поздний ответ после закрытия листа или смены входа.
    private func invite() async {
        guard !busy, let selected, let add = source.addChannelMember else { return }
        busy = true
        failure = nil
        do {
            try await add(channel.id, selected.id)
            guard active, !Task.isCancelled else { return }
            active = false
            dismiss()
        } catch {
            guard active, !Task.isCancelled else { return }
            failure = error as? MobileDirectChatError ?? .Unavailable
            busy = false
        }
    }
}

/// Хранит выбранную незавершённую операцию между открытиями формы.
@MainActor
@Observable
private final class WorkspaceEncryptedChannelDraft {
    var operationID: String?
    var name = ""
    var description = ""
    var members: Set<String> = []

    /// Восстанавливает точные поля сохранённой Core операции.
    func restore(_ operation: MobilePendingEncryptedChannel) {
        operationID = operation.operationId
        name = operation.name
        description = operation.description
        members = Set(operation.members)
    }

    /// Очищает форму после подтверждённого завершения или отказа.
    func reset() {
        operationID = nil
        name = ""
        description = ""
        members = []
    }
}

/// Выбирает участников и продолжает сохранённое создание защищённого канала.
private struct WorkspaceEncryptedChannelScreen: View {
    @Environment(\.dismiss) private var dismiss
    let source: WorkspaceDirectChatSource
    let draft: WorkspaceEncryptedChannelDraft
    let onOpen: (WorkspaceChatDestination) -> Void
    @State private var peers: [WorkspaceDirectChatPeer] = []
    @State private var pending: [MobilePendingEncryptedChannel] = []
    @State private var query = ""
    @State private var busy = false
    @State private var loaded = false
    @State private var directoryFailed = false
    @State private var directoryLoaded = false
    @State private var failed = false
    @State private var stale = false
    @State private var active = true
    @State private var reload = UUID()

    var body: some View {
        @Bindable var draft = draft
        NavigationStack {
            Form {
                if !loaded && !failed { ProgressView() }
                if loaded {
                    if draft.operationID == nil && !pending.isEmpty {
                        Section("Unfinished creations") {
                            ForEach(pending, id: \.operationId) { operation in
                                Button(operation.name) { draft.restore(operation); failed = false }
                            }
                        }
                    }
                    Section {
                        TextField("Channel name", text: $draft.name)
                        TextField("Description (optional)", text: $draft.description, axis: .vertical)
                    }
                    .disabled(draft.operationID != nil)
                    Section("Members") {
                        if !directoryLoaded && !directoryFailed { ProgressView() }
                        if directoryFailed && draft.operationID == nil {
                            Button("Couldn’t load members. Try again.") { directoryFailed = false; reload = UUID() }
                        }
                        TextField("Find a member", text: $query)
                        ForEach(peers.filter {
                            query.isEmpty || $0.name.localizedCaseInsensitiveContains(query)
                                || ($0.email?.localizedCaseInsensitiveContains(query) ?? false)
                        }) { peer in
                            Button {
                                if !draft.members.insert(peer.id).inserted { draft.members.remove(peer.id) }
                            } label: {
                                HStack {
                                    Text(verbatim: peer.name)
                                    Spacer()
                                    if draft.members.contains(peer.id) { Image(systemName: "checkmark") }
                                }
                            }
                            .accessibilityAddTraits(draft.members.contains(peer.id) ? .isSelected : [])
                            .disabled(draft.operationID != nil)
                        }
                    }
                }
                if failed {
                    Text(stale ? "This session is no longer available" : "Couldn’t confirm channel creation. Try again.")
                    if !loaded && !stale { Button("Try again") { failed = false; reload = UUID() } }
                }
            }
            .disabled(busy || stale)
            .workspaceNavigationTitle("New encrypted channel")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { active = false; dismiss() }.disabled(busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(draft.operationID == nil ? "Create" : "Resume creation") { create() }
                        .disabled(!loaded || busy || stale || (draft.operationID == nil && !directoryLoaded)
                            || draft.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .overlay { if busy { ProgressView() } }
        }
        .interactiveDismissDisabled(busy)
        .task(id: reload) {
            guard let loadPending = source.pendingEncrypted else { return }
            do {
                let operations = try await loadPending()
                guard active, !Task.isCancelled else { return }
                pending = operations
                loaded = true
            } catch {
                guard active, !Task.isCancelled else { return }
                stale = (error as? MobileDirectChatError) == .StaleSession
                failed = true
            }
        }
        .task(id: reload) {
            do {
                let directory = try await source.load()
                guard active, !Task.isCancelled else { return }
                peers = directory
                directoryLoaded = true
            } catch {
                guard active, !Task.isCancelled else { return }
                directoryFailed = true
            }
        }
        .onDisappear { active = false }
    }

    /// Повторяет прежний UUID при неизвестном результате, сохраняя секреты в Core.
    private func create() {
        guard loaded, !busy, let stage = source.stageEncrypted, let create = source.createEncrypted else { return }
        busy = true
        failed = false
        Task {
            defer { busy = false }
            do {
                if draft.operationID == nil {
                    let name = draft.name.trimmingCharacters(in: .whitespacesAndNewlines)
                    let description = draft.description.trimmingCharacters(in: .whitespacesAndNewlines)
                    let id = try await stage(name, description, Array(draft.members))
                    guard active, !Task.isCancelled else { return }
                    draft.name = name
                    draft.description = description
                    draft.operationID = id
                }
                guard let id = draft.operationID else { return }
                let result = try await create(id)
                guard active, !Task.isCancelled,
                      let stream = UUID(uuidString: result.streamId),
                      let topic = UUID(uuidString: result.topicId) else {
                    if active { failed = true }
                    return
                }
                let name = draft.name
                draft.reset()
                onOpen(.init(route: .init(scopeID: source.scopeID, streamID: stream, topicID: topic), title: name))
            } catch {
                guard active, !Task.isCancelled else { return }
                let error = error as? MobileDirectChatError
                stale = error == .StaleSession
                if error == .Rejected { draft.operationID = nil }
                failed = true
            }
        }
    }
}
