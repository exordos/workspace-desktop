import OSLog
import SwiftUI
import UIKit
import UserNotifications

/// Принимает события APNs независимо от текущего экрана мессенджера.
@MainActor
final class WorkspaceAppDelegate: NSObject, UIApplicationDelegate {
    let push = WorkspacePushRegistration(
        applicationID: Bundle.main.bundleIdentifier ?? "",
        environment: Bundle.main.object(forInfoDictionaryKey: "WorkspaceAPNSEnvironment") as? String
    )

    func application(_ application: UIApplication,
                     didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        push.receivedToken(deviceToken)
    }

    func application(_ application: UIApplication,
                     didFailToRegisterForRemoteNotificationsWithError error: Error) {
        push.registrationFailed()
        Logger().error("APNs registration failed. Will retry on foreground.")
    }
}

extension WorkspacePushRegistration {
    /// Показывает системный диалог один раз после входа. На симуляторе не отправляем адрес.
    func refreshFromSystem() async {
        #if !targetEnvironment(simulator)
        do {
            try await refresh(permission: {
                let center = UNUserNotificationCenter.current()
                let settings = await center.notificationSettings()
                try Task.checkCancellation()
                switch settings.authorizationStatus {
                case .notDetermined:
                    return try await center.requestAuthorization(options: [.alert, .sound, .badge])
                case .denied: return false
                case .authorized, .provisional, .ephemeral: return true
                @unknown default: throw MobilePushRegistrationError.InvalidInput
                }
            }, register: {
                UIApplication.shared.registerForRemoteNotifications()
            })
        } catch is CancellationError {
            return
        } catch {
            Logger().error("Unable to check notification authorization")
        }
        #endif
    }
}

@main
struct WorkspaceApp: App {
    @UIApplicationDelegateAdaptor(WorkspaceAppDelegate.self) private var delegate

    var body: some Scene {
        WindowGroup {
            Group {
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("--design-system") {
                designSystem
            } else if ProcessInfo.processInfo.arguments.contains("--server-address-probe") {
                LaunchProbe()
            } else if ProcessInfo.processInfo.arguments.contains("--signed-in-shell") {
                WorkspaceSignedInShellPreview()
            } else if ProcessInfo.processInfo.arguments.contains("--folder-channel-fixture")
                        || WorkspaceFolderChannelFixture.usesTopicLinkFixture {
                WorkspaceFolderChannelFixture()
            } else if ProcessInfo.processInfo.arguments.contains("--history-fixture") {
                WorkspaceHistoryFixture()
            } else if ProcessInfo.processInfo.arguments.contains("--audio-call-fixture") {
                WorkspaceAudioCallFixture()
            } else if ProcessInfo.processInfo.arguments.contains("--calendar-fixture") {
                WorkspaceCalendarFixtureScreen()
            } else if ProcessInfo.processInfo.arguments.contains("--mail-fixture") {
                WorkspaceMailFixtureScreen()
            } else if ProcessInfo.processInfo.arguments.contains("--auth-fixture") {
                WorkspaceFixtureAuthFlow(configuration: .init(
                    preconfigured: .init(title: "Example Workspace", origin: "workspace.example")
                ))
            } else {
                WorkspaceSessionRoot(push: delegate.push)
            }
            #else
            WorkspaceSessionRoot(push: delegate.push)
            #endif
            }
            .modifier(WorkspaceCallPresentation())
        }
    }

    #if DEBUG
    /// Открывает образцы компонентов для проверки в симуляторе.
    private var designSystem: some View {
        TabView {
            WorkspaceTokensPreview()
                .tabItem { Label("Основы", systemImage: "paintpalette") }
            WorkspaceAuthControlsPreview()
                .tabItem { Label("Поля и кнопки", systemImage: "rectangle.and.pencil.and.ellipsis") }
            WorkspaceListComponentsPreview()
                .tabItem { Label("Списки", systemImage: "list.bullet") }
        }
    }
    #endif
}

/// Подключает экраны первого входа к координатору и к системной навигации.
struct WorkspaceAuthFlow: View {
    let coordinator: WorkspaceAuthCoordinator
    var configuration: WorkspaceOrganizationScreen.Configuration = .publicService
    var needsReauthentication = false

    var body: some View {
        NavigationStack(path: Binding(
            get: { coordinator.navigationPath },
            set: { coordinator.applyNavigationPath($0) }
        )) {
            organization
                .safeAreaInset(edge: .top) {
                    if needsReauthentication {
                        Text("Your session expired. Sign in again.")
                            .foregroundStyle(WorkspaceColors.secondaryText)
                            .padding(WorkspaceMetrics.Auth.horizontalInset)
                    }
                }
                .navigationDestination(for: WorkspaceAuthDestination.self) { destination in
                    switch destination {
                    case .credentials: credentials
                    case .otp: otp
                    case .projects: projects
                    }
                }
        }
    }

    private var organization: some View {
        @Bindable var coordinator = coordinator
        return WorkspaceOrganizationScreen(
            address: $coordinator.address,
            configuration: configuration,
            state: organizationState,
            onFillAddress: coordinator.fillOrganizationAddress,
            onSelect: { coordinator.selectOrganization($0) }
        )
    }

    @ViewBuilder
    private var credentials: some View {
        @Bindable var coordinator = coordinator
        if let origin = coordinator.organizationOrigin {
            WorkspaceCredentialsScreen(
                organization: .init(title: coordinator.organizationName, origin: origin),
                email: $coordinator.email,
                password: $coordinator.password,
                state: credentialsState,
                onSubmit: { coordinator.submitCredentials(email: $0, password: $1) },
                onLeaveOrganization: { coordinator.goBack() }
            )
        }
    }

    private var otp: some View {
        @Bindable var coordinator = coordinator
        return WorkspaceOTPScreen(
            code: $coordinator.otp,
            state: coordinator.otpState,
            onSubmit: { coordinator.submitOTP() },
            onGoBack: { coordinator.goBack() }
        )
    }

    private var projects: some View {
        WorkspaceProjectScreen(
            projects: coordinator.projects,
            state: coordinator.projectState,
            canGoBack: coordinator.canGoBack,
            onSelect: { coordinator.selectProject($0) },
            onRetry: { coordinator.retryProject() },
            onBack: { coordinator.goBack() }
        )
    }

    private var organizationState: WorkspaceOrganizationScreen.State {
        switch coordinator.organizationState {
        case .ready: .ready
        case .checking: .checking
        case .invalidAddress:
            .invalidAddress(message: workspaceLocalized("Enter a valid organization address."))
        case .unavailable:
            .unavailable(message: workspaceLocalized("Check the address and try again.")) {
                coordinator.retryOrganization()
            }
        }
    }

    private var credentialsState: WorkspaceCredentialsScreen.State {
        switch coordinator.credentialsState {
        case .ready: .ready
        case .submitting: .submitting
        case .invalidCredentials: .invalidCredentials
        case .noProjects: .noProjects
        case .unavailable:
            .unavailable(message: workspaceLocalized("Couldn’t sign in. Try again."))
        }
    }
}

/// Подключает к оболочке корни доступных разделов текущего проекта.
struct WorkspaceSignedInContent: View {
    let scope: WorkspaceSignedInScope
    let chatSource: WorkspaceChatListSource
    let historySource: (WorkspaceHistoryRoute) -> WorkspaceHistorySource
    var mentionSource: WorkspaceMentionsSource?
    var markedSource: WorkspaceMentionsSource?
    var draftsSource: WorkspaceDraftsSource?
    var folderSource: WorkspaceFolderChannelSource?
    var mailSource: WorkspaceMailSource?
    var calendarSource: WorkspaceCalendarSource?
    var profileSource: WorkspaceOwnProfileSource?
    var sections: [WorkspaceSignedInSection] = [.messenger, .profile]
    var topicLinkID: UUID?
    var takeTopicLink: ((UUID, WorkspaceFolderChannelModel) -> WorkspaceFolderChannelTopicSelection?)?
    var onClearCache: (() -> Void)?
    var onSignOut: (() -> Void)?
    var onShowAccounts: (() -> Void)?

    var body: some View {
        WorkspaceSignedInCatalog(content: self)
            .id(scope.id)
    }
}

/// Держит подписку на папки над стеком, пока открыт текущий вход.
private struct WorkspaceSignedInCatalog: View {
    let content: WorkspaceSignedInContent
    @Environment(\.locale) private var systemLocale
    @State private var folders: WorkspaceFolderChannelModel?
    @State private var profile: WorkspaceProfileModel
    @State private var preferences: WorkspaceProfilePreferences

    init(content: WorkspaceSignedInContent) {
        self.content = content
        _profile = State(initialValue: WorkspaceProfileModel(source: content.profileSource))
        _preferences = State(initialValue: WorkspaceProfilePreferences(accountID: content.scope.id.owner.accountID))
        _folders = State(initialValue: content.folderSource.map {
            WorkspaceFolderChannelModel(scopeID: content.scope.id, source: $0)
        })
    }

    var body: some View {
        Group {
            if let folders {
                shell.modifier(WorkspaceFolderChannelObservation(model: folders))
            } else {
                shell
            }
        }
        .environment(\.workspaceProfilePreferences, preferences)
        .environment(\.workspaceCompactChatRows, preferences.compact)
        .environment(\.locale, preferences.language.isEmpty ? systemLocale : Locale(identifier: preferences.language))
        .preferredColorScheme(preferences.colorScheme)
        .tint(preferences.accent)
        .task { await profile.load() }
        .task { await profile.loadAvatar() }
    }

    private var shell: some View {
        WorkspaceSignedInShell(
            scope: content.scope,
            sections: content.sections,
            avatar: profile.avatar,
            topicLinkID: folders != nil && folders?.status != .loading ? content.topicLinkID : nil,
            takeTopicLink: { id in
                guard let folders else { return nil }
                return content.takeTopicLink?(id, folders)
            }
        ) { section in
            switch section {
            case .profile:
                WorkspaceOwnProfileScreen(
                    scope: content.scope,
                    model: profile,
                    folders: folders,
                    onClearCache: content.onClearCache,
                    onSignOut: content.onSignOut,
                    onShowAccounts: content.onShowAccounts
                )
            case .messenger:
                messenger
            case .mail:
                if let source = content.mailSource {
                    WorkspaceMailScreen(scopeID: content.scope.id, source: source)
                }
            case .calendar:
                if let source = content.calendarSource {
                    WorkspaceCalendarScreen(scopeID: content.scope.id, source: source)
                }
            }
        }
    }

    @ViewBuilder
    private var messenger: some View {
        let scopeID = content.scope.id
        if let folders {
            WorkspaceFolderChannelScreen(
                scopeID: scopeID,
                model: folders,
                initialCatalog: {
                    WorkspaceChatListScreen(
                        scopeID: scopeID,
                        source: content.chatSource,
                        historySource: content.historySource,
                        registersHistory: false
                    )
                },
                topicDestination: { selection in
                    topicHistory(selection)
                }
            )
            .workspaceDirectHistory(scopeID: scopeID, source: content.historySource)
            .toolbar {
                if content.draftsSource != nil {
                    ToolbarItem(placement: .topBarTrailing) {
                        NavigationLink(value: WorkspaceDraftsDestination()) {
                            Label("Drafts", systemImage: "doc.text")
                        }
                    }
                }
                if content.markedSource != nil {
                    ToolbarItem(placement: .topBarTrailing) {
                        NavigationLink(value: WorkspaceMarkedDestination()) {
                            Label("Bookmarked messages", systemImage: "bookmark")
                        }
                    }
                }
                if content.mentionSource != nil {
                    ToolbarItem(placement: .topBarTrailing) {
                        NavigationLink(value: WorkspaceMentionsDestination()) {
                            Label("Mentions", systemImage: "at")
                        }
                    }
                }
            }
            .navigationDestination(for: WorkspaceDraftsDestination.self) { _ in
                if let source = content.draftsSource {
                    WorkspaceDraftsScreen(scopeID: scopeID, source: source, folders: folders)
                }
            }
            .navigationDestination(for: WorkspaceMarkedDestination.self) { _ in
                if let source = content.markedSource {
                    WorkspaceMentionsScreen(scopeID: scopeID, source: source, folders: folders, marked: true)
                }
            }
            .navigationDestination(for: WorkspaceMentionsDestination.self) { _ in
                if let source = content.mentionSource {
                    WorkspaceMentionsScreen(scopeID: scopeID, source: source, folders: folders)
                }
            }
        } else {
            WorkspaceChatListScreen(scopeID: scopeID, source: content.chatSource, historySource: content.historySource)
        }
    }

    /// Показывает одну тему с названием её канала в системной панели.
    private func topicHistory(_ selection: WorkspaceFolderChannelTopicSelection) -> some View {
        let route = WorkspaceHistoryRoute(
            scopeID: selection.scopeID,
            streamID: selection.streamID,
            topicID: selection.topicID
        )
        return WorkspaceHistoryScreen(
            route: route, title: selection.topicTitle, source: content.historySource(route),
            channelTitle: selection.channelTitle, topicColor: selection.topicColor
        )
        .toolbar(.hidden, for: .tabBar)
    }
}

#if DEBUG
/// Прогоняет сценарий первого входа с ответами из памяти.
private struct WorkspaceFixtureAuthFlow: View {
    @State private var coordinator = WorkspaceAuthCoordinator(worker: .fixture)
    let configuration: WorkspaceOrganizationScreen.Configuration

    var body: some View {
        if let scope = WorkspaceSignedInScope(fixture: coordinator) {
            WorkspaceSignedInContent(
                scope: scope,
                chatSource: .fixture(scopeID: scope.id),
                historySource: { .fixture(route: $0) }
            )
        } else {
            WorkspaceAuthFlow(coordinator: coordinator, configuration: configuration)
        }
    }
}
#endif

#if DEBUG
/// Проба нормализации адреса через Rust. Доступна по аргументу запуска.
struct LaunchProbe: View {
    @State private var navigation = WorkspaceNavigation()
    @FocusState private var editing: Bool

    var body: some View {
        @Bindable var navigation = navigation
        NavigationStack(path: $navigation.path) {
            Form {
                Section("Адрес организации") {
                    TextField("demo.example", text: $navigation.address)
                        .accessibilityIdentifier("server")
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .focused($editing)
                        .onSubmit(check)
                    Button("Проверить адрес", action: check)
                        .accessibilityIdentifier("check")
                }
                Section {
                    Text("Введите адрес для проверки")
                        .foregroundStyle(.secondary)
                } header: {
                    Text("Ответ workspace-core")
                } footer: {
                    Text("SwiftUI → Rust · Без подключения к серверу")
                }
            }
            .workspaceNavigationTitle("Workspace")
            .navigationDestination(for: WorkspaceRoute.self) { route in
                switch route {
                case .serverCheck:
                    Form {
                        Section {
                            serverStatus(for: route)
                        } header: {
                            Text("Ответ workspace-core")
                        } footer: {
                            Text("SwiftUI → Rust · Без подключения к серверу")
                        }
                    }
                    .workspaceNavigationTitle("Проверка адреса")
                    .navigationBarTitleDisplayMode(.inline)
                    .task(id: route) { await navigation.checkServer(for: route) }
                    .onDisappear { navigation.stop(for: route) }
                }
            }
        }
    }

    /// Скрывает клавиатуру и открывает результат для введённого адреса.
    private func check() {
        editing = false
        navigation.openServerCheck(address: navigation.address)
    }

    /// Показывает состояние текущего запроса и передаёт повтор в навигацию.
    @ViewBuilder
    private func serverStatus(for route: WorkspaceRoute) -> some View {
        switch navigation.serverPhase(for: route) {
        case .loading:
            WorkspaceScreenStatus(state: .loading(title: "Проверяем адрес"))
        case .empty:
            WorkspaceScreenStatus(state: .empty(title: "Адрес ещё не проверен", message: nil))
        case .error:
            WorkspaceScreenStatus(state: .error(
                title: "Некорректный адрес",
                message: nil,
                retryTitle: "Повторить"
            ) {
                navigation.retryServerCheck(for: route)
            })
        case .ready(let origin):
            Label(origin, systemImage: "checkmark.circle.fill")
                .foregroundStyle(.green)
        }
    }
}

#Preview {
    LaunchProbe()
}

#endif

#if DEBUG
private extension WorkspaceAuthWorker {
    /// Даёт пройти те же экраны с управляемыми ответами без сети и хранилища.
    static let fixture = Self(
        checkOrganization: { address in
            guard address == "workspace.example" || address == "https://workspace.example" else {
                throw OrganizationCheckError.InvalidAddress
            }
            return .init(origin: "https://workspace.example", name: "Example Workspace")
        },
        begin: { _, email, password, code in
            guard ["member@example.com", "otp@example.com"].contains(email),
                  password == "example" else { throw LoginError.InvalidCredentials }
            if email == "otp@example.com" {
                guard let code else { throw LoginError.OtpRequired }
                guard code == "123456" else { throw LoginError.InvalidOtp }
            }
            return .init(attemptId: 1, projects: [
                .init(id: "design", name: "Design", organizationId: "example"),
                .init(id: "engineering", name: "Engineering", organizationId: "example"),
            ])
        },
        complete: { _, projectID in
            .init(accountId: "example-account", organizationId: "example",
                  server: "https://workspace.example", projectId: projectID, userId: "example-user")
        },
        cancel: { _ in }
    )
}
#endif

/// Хранит язык текущего профиля для строк, создаваемых вне SwiftUI.
final class WorkspaceLocalization: @unchecked Sendable {
    static let shared = WorkspaceLocalization()
    private let lock = NSLock()
    private var language = ""

    /// Меняет язык при открытии профиля или выборе языка.
    func setLanguage(_ value: String) {
        lock.lock()
        defer { lock.unlock() }
        language = value
    }

    /// Возвращает локаль профиля или системную локаль.
    var locale: Locale {
        lock.lock()
        defer { lock.unlock() }
        return language.isEmpty ? .current : Locale(identifier: language)
    }
}

/// Переводит строку с учётом языка текущего профиля.
func workspaceLocalized(_ resource: LocalizedStringResource) -> String {
    var resource = resource
    resource.locale = WorkspaceLocalization.shared.locale
    return String(localized: resource)
}

/// Передаёт переведённый заголовок в навигацию, включая системную кнопку назад.
struct WorkspaceNavigationTitle: ViewModifier {
    @Environment(\.locale) private var locale
    let title: LocalizedStringResource

    /// Обновляет заголовок при смене языка профиля.
    func body(content: Content) -> some View {
        var localizedTitle = title
        localizedTitle.locale = locale
        return content.navigationTitle(Text(verbatim: String(localized: localizedTitle)))
    }
}

extension View {
    /// Задаёт заголовок экрана с учётом языка профиля.
    func workspaceNavigationTitle(_ title: LocalizedStringResource) -> some View {
        modifier(WorkspaceNavigationTitle(title: title))
    }
}


/// Показывает локальную подпись с языком текущего профиля.
struct WorkspaceLocalizedText: View {
    @Environment(\.locale) private var locale
    let resource: LocalizedStringResource

    /// Сохраняет ключ до момента отображения.
    init(_ resource: LocalizedStringResource) {
        self.resource = resource
    }

    /// Разрешает перевод заново при изменении языка.
    var body: some View {
        var resource = resource
        resource.locale = locale
        return Text(verbatim: String(localized: resource))
    }
}
