import Foundation
import Observation
import OSLog
import SwiftUI

/// Оболочка приложения открывает системный профиль до показа формы входа.
struct WorkspaceSessionRoot: View {
    let push: WorkspacePushRegistration
    @Environment(\.scenePhase) private var scenePhase
    @State private var foreground = WorkspaceForegroundRecovery()
    @State private var session = WorkspaceSessionCoordinator()

    var body: some View {
        let request = push.request(for: session.pushSessions)
        let canRegister = scenePhase == .active && !request.sessions.isEmpty
        Group {
            if session.openFailed {
                status(error("Couldn’t open your Workspace profile", retry: session.retryOpen))
            } else if session.isLoggingOut {
                status(.loading(title: workspaceLocalized("Signing out")))
            } else if let context = session.signedIn {
                signedIn(context.scope, auth: context.auth, owner: context.owner)
            } else if session.needsBackgroundLogoutRetry {
                status(error("Couldn’t finish signing out", retry: session.retryBackgroundLogout))
            } else if session.hasPendingLogout {
                status(error("Couldn’t finish signing out", retry: session.retryLogout))
            } else if session.addition != nil {
                status(.loading(title: workspaceLocalized("Confirming your session")))
            } else if session.isRestoring {
                status(.loading(title: workspaceLocalized("Restoring your session")))
            } else if session.restoreFailed {
                status(error("Couldn’t restore your session", retry: session.retryRestore))
            } else if let coordinator = session.authFlow {
                WorkspaceAuthFlow(coordinator: coordinator, needsReauthentication: session.needsReauthentication)
            }
        }
        .sheet(item: Binding(
            get: { session.accountSheet },
            set: { if $0 == nil { session.dismissAccounts() } }
        )) { sheet in
            accounts(sheetID: sheet.id)
        }
        .onChange(of: session.signedIn?.scope.id, initial: true) { _, next in
            WorkspaceLiveCall.shared.sessionChanged(to: next)
        }
        .onChange(of: scenePhase, initial: true) { _, phase in
            session.updateInactivity(phase)
            foreground.update(phase, wake: session.wakeRealtime)
        }
        .alert("Couldn’t save your account selection", isPresented: Binding(
            get: { session.selectionSaveFailed },
            set: { if !$0 { session.clearSelectionError() } }
        )) {
            Button("OK", role: .cancel, action: session.clearSelectionError)
        }
        .alert("Couldn’t clear the cache", isPresented: Binding(
            get: { session.cacheClearFailed },
            set: { if !$0 { session.clearCacheError() } }
        )) {
            Button("OK", role: .cancel, action: session.clearCacheError)
        }
        .onOpenURL(perform: session.receiveTopicLink)
        .task(id: canRegister) {
            if canRegister {
                await push.refreshFromSystem()
            } else {
                push.reset()
            }
        }
        .task(id: request) {
            guard canRegister, let auth = session.auth else { return }
            await push.reconcile(request, send: auth.reconcilePushRegistration) { failure in
                Logger().error("Push registration failed: \(String(describing: failure), privacy: .public)")
            }
        }
        .task(id: session.openRequest) { await session.run() }
    }

    /// Показывает ошибку рядом с рабочими разделами, сохраняя их текущий экран.
    private func signedIn(_ scope: WorkspaceSignedInScope, auth: MobileAuth, owner: OwnerContext) -> some View {
        let presentationID = session.presentation.id
        return WorkspaceSignedInContent(
            scope: scope,
            chatSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            historySource: { .live(auth: auth, owner: owner, route: $0) },
            mentionSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            markedSource: .init(load: { _, marker in
                try await auth.loadMobileMentions(owner: owner, generation: scope.id.generation, unread: false, marked: true, marker: marker)
            }),
            draftsSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            folderSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            mailSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            calendarSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            profileSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            sections: [.messenger, .mail, .calendar, .profile],
            topicLinkID: session.topicLinks.requestID(for: scope.id),
            takeTopicLink: { id, folders in
                session.takeTopicLink(id, scopeID: scope.id, presentationID: presentationID, folders: folders)
            },
            onClearCache: session.canSignOut(from: scope.id) ? {
                session.clearCache(from: scope.id, presentationID: presentationID)
            } : nil,
            onSignOut: session.canSignOut(from: scope.id) ? {
                session.signOut(from: scope.id, presentationID: presentationID)
            } : nil,
            onShowAccounts: { session.showAccounts(presentationID: presentationID) }
        )
        .environment(\.workspaceDirectChatSource, .live(auth: auth, owner: owner, generation: scope.id.generation))
        .environment(\.workspaceProfileSource, .live(auth: auth, owner: owner, scope: scope.id))
        .environment(\.workspaceAvatarSource, .live(auth: auth, owner: owner, scopeID: scope.id))
        .id(presentationID)
        .safeAreaInset(edge: .top, spacing: 0) {
            if session.needsBackgroundLogoutRetry {
                recoveryBanner("Couldn’t finish signing out", retrying: false, retry: session.retryBackgroundLogout)
            } else if session.hasPendingLogout {
                recoveryBanner("Couldn’t finish signing out", retrying: false, retry: session.retryLogout)
            } else if session.needsVisibleSessionRetry {
                recoveryBanner("Workspace connection interrupted", retrying: session.isRestoring) {
                    session.retryVisibleSession(scope.id, presentationID: presentationID)
                }
            } else if session.foregroundFailure == presentationID {
                recoveryBanner("Couldn’t reconnect Workspace", retrying: false) {
                    guard session.presentation.id == presentationID else { return }
                    session.wakeRealtime()
                }
            }
        }
    }

    /// Даёт повторить команду, не закрывая выбранный раздел.
    private func recoveryBanner(
        _ title: LocalizedStringKey,
        retrying: Bool,
        retry: @escaping () -> Void
    ) -> some View {
        HStack {
            Text(title)
                .font(WorkspaceType.caption)
                .foregroundStyle(WorkspaceColors.primaryText)
            Spacer()
            if retrying {
                ProgressView()
                    .accessibilityLabel("Restoring your session")
            } else {
                Button("Try again", action: retry)
            }
        }
        .padding(.horizontal, WorkspaceMetrics.Auth.horizontalInset)
        .padding(.vertical, 8)
        .background(.regularMaterial)
    }

    /// Форма добавления использует тот же путь входа внутри открытого листа.
    private func accounts(sheetID: UUID) -> some View {
        VStack(spacing: 0) {
            HStack {
                Spacer()
                Button("Cancel", action: session.dismissAccounts)
            }
            .padding(WorkspaceMetrics.Auth.horizontalInset)

            if let addition = session.addition {
                if let scope = addition.flow.signedInScopeID {
                    if session.canRetryAddedSession(addition.id, scope: scope) {
                        status(error("Couldn’t confirm your session") {
                            session.retryAddedSession(addition.id, scope: scope)
                        })
                    } else {
                        status(.loading(title: workspaceLocalized("Confirming your session")))
                    }
                } else {
                    WorkspaceAuthFlow(coordinator: addition.flow)
                        .id(addition.id)
                }
            } else {
                WorkspaceAccountSwitcher(
                    rows: session.accountRows,
                    selectedID: session.selectedOwner,
                    onSelect: { session.selectAccount($0, sheetID: sheetID) },
                    onAdd: session.beginAdd
                )
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
    }

    /// Показывает состояние профиля на том же фоне, что и форма входа.
    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
            .frame(maxHeight: .infinity)
            .background { WorkspaceColors.background.ignoresSafeArea() }
    }

    /// Связывает ошибку запуска или команды с её повтором.
    private func error(_ title: LocalizedStringResource, retry: @escaping () -> Void)
        -> WorkspaceScreenStatus.State
    {
        .error(
            title: workspaceLocalized(title),
            message: nil,
            retryTitle: workspaceLocalized("Try again"),
            retry: retry
        )
    }
}

/// Запоминает переход в фон, даже если перед возвращением iOS сообщает inactive.
struct WorkspaceForegroundRecovery {
    private var wasInBackground = false

    /// Передаёт сигнал один раз, когда сцена становится активной после фона.
    mutating func update(_ phase: ScenePhase, wake: () -> Void) {
        if phase == .background {
            wasInBackground = true
        } else if phase == .active, wasInBackground {
            wasInBackground = false
            wake()
        }
    }
}

/// Отличает повторный показ того же входа после смены аккаунта или выхода.
struct WorkspaceAccountPresentation {
    private(set) var id = UUID()
    private var scopeID: WorkspaceSignedInScope.ID?

    /// Отзывает действия и локальную навигацию прежнего экрана.
    mutating func update(_ scopeID: WorkspaceSignedInScope.ID?) {
        guard self.scopeID != scopeID else { return }
        self.scopeID = scopeID
        id = UUID()
    }
}

/// Хранит состояние оболочки. Право открыть проект определяет только снимок Rust.
@MainActor
@Observable
private final class WorkspaceSessionCoordinator {
    private(set) var openRequest = UUID()
    private(set) var openFailed = false
    private(set) var isRestoring = true
    private(set) var isLoggingOut = false
    private(set) var authFlow: WorkspaceAuthCoordinator?

    private static let log = Logger(subsystem: "com.exordos.workspace", category: "Session")
    private(set) var topicLinks = WorkspaceTopicLinkInbox()
    private(set) var presentation = WorkspaceAccountPresentation()
    private(set) var selectionSaveFailed = false
    private(set) var foregroundFailure: UUID?
    private var preferredAccountID: String?
    private var initialRestorePending = true
    private(set) var auth: MobileAuth?
    private var snapshots: [SessionSnapshot] = []
    private var restoreCommandFailed = false
    private(set) var cacheClearFailed = false
    private var clearingCache = false
    private let inactivity = WorkspaceAccountInactivity()
    private var scenePhase: ScenePhase = .active
    private var backgroundLogoutOwner: String?
    private var failedBackgroundLogouts: Set<String> = []

    var needsBackgroundLogoutRetry: Bool { !failedBackgroundLogouts.isEmpty }

    /// Исключает входы, для которых уже начался выход или истёк срок активности.
    var pushSessions: [SessionSnapshot] {
        guard !isRestoring, auth != nil else { return [] }
        let now = Date()
        return snapshots.filter {
            $0.owner != logoutTarget?.owner && $0.owner.accountId != backgroundLogoutOwner
                && !inactivity.isExpired($0.owner.accountId, now: now)
        }
    }

    /// Повторяет выход фонового аккаунта по актуальному снимку.
    func retryBackgroundLogout() {
        guard let auth, backgroundLogoutOwner == nil else { return }
        failedBackgroundLogouts.removeAll()
        refresh(using: auth)
    }

    /// Временно недоступный вход сохраняет срок наравне с активным.
    private var inactivityAccounts: [String] {
        snapshots.filter { $0.status == .active || $0.status == .temporarilyUnavailable }
            .map { $0.owner.accountId }
    }

    /// Учитывает фон для всех активных входов, включая невыбранные.
    func updateInactivity(_ phase: ScenePhase) {
        scenePhase = phase
        let accounts = inactivityAccounts
        if phase == .background {
            inactivity.enterBackground(accounts: accounts, now: Date())
        } else if phase == .active {
            failedBackgroundLogouts.removeAll()
            inactivity.enterForeground(accounts: accounts, now: Date())
            enforceInactivity()
        }
    }

    /// Запускает обычный выход до открытия просроченного входа.
    private func enforceInactivity() {
        guard scenePhase == .active, !isLoggingOut, logoutTarget == nil, backgroundLogoutOwner == nil,
              let auth else { return }
        if snapshots.contains(where: {
            $0.status == .signingOut && !inactivity.isExpired($0.owner.accountId, now: Date())
        }) { return }
        if let target = selection.visible, inactivity.isExpired(target.owner.accountId, now: Date()) {
            startLogout(target, using: auth)
            return
        }
        let retry = snapshots.first {
            $0.status == .signingOut && inactivity.isExpired($0.owner.accountId, now: Date())
                && !failedBackgroundLogouts.contains($0.owner.accountId)
        }
        let candidates = snapshots.filter { !failedBackgroundLogouts.contains($0.owner.accountId) }
        guard let target = retry ?? inactivity.expiredSession(in: candidates, now: Date()) else { return }
        backgroundLogoutOwner = target.owner.accountId
        Task {
            do {
                try await auth.logout(owner: target.owner, generation: target.generation)
                guard self.auth === auth else { return }
                inactivity.remove(target.owner.accountId)
                backgroundLogoutOwner = nil
                if preferredAccountID == target.owner.accountId {
                    preferredAccountID = try? auth.preferredAccount()
                }
            } catch {
                guard self.auth === auth else { return }
                failedBackgroundLogouts.insert(target.owner.accountId)
                backgroundLogoutOwner = nil
                Self.log.error("Could not sign out inactive account")
            }
            guard self.auth === auth else { return }
            refresh(using: auth)
        }
    }

    /// Закрывает сообщение об ошибке очистки.
    func clearCacheError() { cacheClearFailed = false }
    private var logoutTarget: SessionSnapshot?
    private var selection = WorkspaceAccountSelection()
    private var primaryFlowID = UUID()
    private var labels: [WorkspaceSignedInScope.ID: AccountLabels] = [:]
    private(set) var accountSheet: AccountSheet?
    var accountsPresented: Bool { accountSheet != nil }
    private(set) var addition: Addition?

    /// Отличает повторное открытие листа для того же экрана.
    struct AccountSheet: Identifiable {
        let id = UUID()
    }

    struct Addition {
        let id: UUID
        let flow: WorkspaceAuthCoordinator
    }

    private struct AccountLabels: Hashable {
        let organization: String?
        let project: String?
    }

    var selectedOwner: OwnerContext? { selection.selectedOwner }

    /// Привязывает системный URL к выбранному входу или к первому восстановлению при запуске.
    func receiveTopicLink(_ url: URL) {
        let session = topicLinkSession
        topicLinks.receive(url, in: session)
    }

    /// Разбирает ссылку только после загрузки каталога того же подтверждённого входа.
    func takeTopicLink(
        _ id: UUID,
        scopeID: WorkspaceSignedInScope.ID,
        presentationID: UUID,
        folders: WorkspaceFolderChannelModel
    ) -> WorkspaceFolderChannelTopicSelection? {
        guard presentation.id == presentationID, let context = signedIn,
              context.scope.id == scopeID, !isLoggingOut else { return nil }
        return topicLinks.take(id, scopeID: scopeID, folders: folders) { url in
            try? context.auth.resolveWorkspaceTopicLink(
                owner: context.owner, generation: scopeID.generation, url: url.absoluteString
            )
        }
    }

    /// При выходе и смене входа старый URL больше не может открыть экран.
    private var topicLinkSession: WorkspaceTopicLinkInbox.Session {
        if !isLoggingOut, let scope = signedIn?.scope { return .scoped(scope.id) }
        if initialRestorePending, !openFailed, !hasPendingLogout { return .restoring }
        return .unavailable
    }

    /// Применяет изменения входа до следующего кадра, включая переключения между аккаунтами.
    private func updatePresentation() {
        let session = topicLinkSession
        if case let .scoped(scopeID) = session {
            presentation.update(scopeID)
        } else {
            presentation.update(nil)
        }
        topicLinks.update(session)
    }

    var accountRows: [WorkspaceAccountSwitcher.Row] {
        let rows: [WorkspaceAccountSwitcher.Row] = selection.activeSessions.map { snapshot in
            let scope = scope(for: snapshot)
            let host = URL(string: snapshot.owner.server)?.host ?? snapshot.owner.server
            return .init(
                id: scope.id,
                owner: snapshot.owner,
                title: labels[scope.id]?.organization ?? host,
                subtitle: scope.projectName
            )
        }
        let groups = Dictionary(grouping: rows) {
            AccountLabels(organization: $0.title, project: $0.subtitle)
        }
        return rows.map { row in
            let key = AccountLabels(organization: row.title, project: row.subtitle)
            guard let matches = groups[key], matches.count > 1, let project = row.subtitle else { return row }
            let user = row.owner.userId
            let distinctUser = matches.filter { $0.owner.userId == user }.count == 1
            var labeled = row
            labeled.subtitle = "\(project) · \(distinctUser ? user : row.owner.accountId)"
            return labeled
        }
    }

    var needsVisibleSessionRetry: Bool {
        selection.visible?.status == .temporarilyUnavailable
    }

    /// Открывает список только вместе с подтверждённой оболочкой.
    func showAccounts(presentationID: UUID) {
        guard presentation.id == presentationID, signedIn != nil, !isLoggingOut,
              accountSheet == nil else { return }
        accountSheet = AccountSheet()
    }

    /// Отменяет намерение даже при системном закрытии листа жестом.
    func dismissAccounts() {
        if let addition {
            selection.cancelAdd(addition.id)
            addition.flow.dismiss()
            self.addition = nil
            selection.update(snapshots, preferredAccountID: preferredAccountID)
            updatePresentation()
        }
        accountSheet = nil
    }

    /// Подтверждает точное поколение строки только в том листе, где её показали.
    func selectAccount(_ id: WorkspaceSignedInScope.ID, sheetID: UUID) {
        guard accountSheet?.id == sheetID, addition == nil, let auth, !isLoggingOut else { return }
        refresh(using: auth)
        guard accountSheet?.id == sheetID, addition == nil,
              let target = selection.switchTarget(from: id) else { return }
        if savePreferred(target, using: auth) {
            selection.select(target.owner)
            enforceInactivity()
            updatePresentation()
        }
        dismissAccounts()
    }

    /// Убирает сообщение, оставляя возможность снова выбрать аккаунт.
    func clearSelectionError() {
        selectionSaveFailed = false
    }

    /// Сохраняет выбор по точному снимку и запоминает его для следующих обновлений.
    @discardableResult
    private func savePreferred(_ session: SessionSnapshot, using auth: MobileAuth) -> Bool {
        do {
            try auth.savePreferredAccount(owner: session.owner, generation: session.generation)
            preferredAccountID = session.owner.accountId
            Self.log.info("Saved account selection")
            return true
        } catch {
            Self.log.error("Could not save account selection")
            selectionSaveFailed = true
            return false
        }
    }

    /// Подключает отдельную форму к существующему профилю и сохраняет текущий экран.
    func beginAdd() {
        guard accountsPresented, addition == nil, let auth else { return }
        let id = selection.beginAdd()
        let flow = WorkspaceAuthCoordinator(worker: .live(auth: auth)) { [weak self, weak auth] in
            guard let self, let auth, self.auth === auth, addition?.id == id else { return }
            refresh(using: auth)
        }
        addition = .init(id: id, flow: flow)
    }

    var restoreFailed: Bool {
        restoreCommandFailed ||
            snapshots.contains { $0.status == .temporarilyUnavailable || $0.status == .restoring }
    }

    var needsReauthentication: Bool {
        snapshots.contains { $0.status == .reauthenticationRequired }
    }

    var hasPendingLogout: Bool {
        logoutTarget != nil || snapshots.contains {
            $0.status == .signingOut && $0.owner.accountId != backgroundLogoutOwner
                && !failedBackgroundLogouts.contains($0.owner.accountId)
        }
    }

    /// Возвращает данные для разделов и их подписок из одного подтверждённого снимка.
    var signedIn: (scope: WorkspaceSignedInScope, auth: MobileAuth, owner: OwnerContext)? {
        guard let auth, let visible = selection.visible, logoutTarget == nil,
              !inactivity.isExpired(visible.owner.accountId, now: Date()) else { return nil }
        return (scope(for: visible), auth, visible.owner)
    }

    /// Берёт имя только из формы, подтвердившей это поколение.
    private func scope(for session: SessionSnapshot) -> WorkspaceSignedInScope {
        let id = WorkspaceSignedInScope(context: session.owner, generation: session.generation, projectName: nil).id
        return .init(context: session.owner, generation: session.generation, projectName: labels[id]?.project)
    }

    /// Открывает один профиль и слушает изменения до отмены корневой задачи.
    func run() async {
        let request = openRequest
        isRestoring = true
        do {
            let (profile, preferred) = try await Task.detached {
                let profile = try MobileAuth(
                    applicationSupportPath: URL.applicationSupportDirectory.path,
                    cachesPath: URL.cachesDirectory.path
                )
                return (profile, Result { try profile.preferredAccount() })
            }.value
            defer { profile.close() }
            guard !Task.isCancelled, request == openRequest else { return }

            let subscription = try profile.subscribeToSessions()
            auth = profile
            switch preferred {
            case let .success(accountID):
                preferredAccountID = accountID
                Self.log.info("Opened profile, has saved selection: \(accountID != nil)")
            case .failure:
                preferredAccountID = nil
                Self.log.error("Could not read saved account selection")
            }
            resetAuthFlow(using: profile)
            await withTaskCancellationHandler {
                async let initialRestore: Void = restore(using: profile)
                while await subscription.next() != nil {
                    guard !Task.isCancelled, auth === profile else { break }
                    refresh(using: profile)
                }
                _ = await initialRestore
            } onCancel: {
                // UniFFI next() ждёт событие Rust. Закрытие разблокирует его при уходе оболочки.
                profile.close()
            }
            guard auth === profile else { return }
            dismissAccounts()
            auth = nil
            backgroundLogoutOwner = nil
            failedBackgroundLogouts.removeAll()
            authFlow?.dismiss()
            authFlow = nil
            snapshots = []
            logoutTarget = nil
            selection = WorkspaceAccountSelection()
            preferredAccountID = nil
            selectionSaveFailed = false
            labels = [:]
            isLoggingOut = false
            initialRestorePending = false
            updatePresentation()
            openFailed = !Task.isCancelled && !clearingCache
        } catch {
            guard !Task.isCancelled, request == openRequest else { return }
            openFailed = true
            initialRestorePending = false
            updatePresentation()
        }
    }

    /// Передаёт сигнал текущему профилю без пересоздания экрана и подписок.
    func wakeRealtime() {
        do {
            if let context = signedIn {
                try context.auth.resumeMessenger(owner: context.owner, generation: context.scope.id.generation)
            } else {
                try auth?.wakeRealtime()
            }
            foregroundFailure = nil
        } catch {
            Self.log.error("Workspace foreground synchronization could not start")
            foregroundFailure = presentation.id
        }
    }

    /// Повторяет открытие профиля после системной ошибки.
    func retryOpen() {
        guard openFailed else { return }
        openFailed = false
        openRequest = UUID()
    }

    /// Повторяет восстановление с тем же профилем и той же подпиской.
    func retryRestore() {
        guard let auth, !isRestoring else { return }
        isRestoring = true
        Task { await restore(using: auth) }
    }

    /// Предлагает повтор для временного сбоя действующей попытки с тем же поколением.
    func canRetryAddedSession(_ id: UUID, scope: WorkspaceSignedInScope.ID) -> Bool {
        accountsPresented && addition?.id == id && addition?.flow.signedInScopeID == scope &&
            !isRestoring && selection.addedRetryTarget(id, scope: scope, snapshots: snapshots) != nil
    }

    /// Повторяет обновление того же входа, который ждёт открытая форма.
    func retryAddedSession(_ id: UUID, scope: WorkspaceSignedInScope.ID) {
        guard let auth, accountsPresented, addition?.id == id else { return }
        refresh(using: auth)
        guard addition?.id == id, addition?.flow.signedInScopeID == scope, !isRestoring,
              let target = selection.addedRetryTarget(id, scope: scope, snapshots: snapshots) else { return }
        startSessionRetry(target, using: auth)
    }

    /// Повторяет обновление только для поколения, показанного на рабочем экране.
    func retryVisibleSession(_ id: WorkspaceSignedInScope.ID, presentationID: UUID) {
        guard let auth, !isRestoring else { return }
        refresh(using: auth)
        guard presentation.id == presentationID, let target = selection.visible, target.status == .temporarilyUnavailable,
              scope(for: target).id == id else { return }
        startSessionRetry(target, using: auth)
    }

    /// Обновляет снимки после повтора, чтобы экран показал текущий статус сессии.
    private func startSessionRetry(_ target: SessionSnapshot, using auth: MobileAuth) {
        isRestoring = true
        Task {
            try? await auth.retrySession(owner: target.owner, generation: target.generation)
            guard self.auth === auth else { return }
            refresh(using: auth)
            isRestoring = false
        }
    }

    /// Скрывает выход, если снимок выбранного экрана больше не активен.
    func canSignOut(from id: WorkspaceSignedInScope.ID) -> Bool {
        !isLoggingOut && !hasPendingLogout && selection.logoutTarget(from: id) != nil
    }

    /// Останавливает показ сессии, очищает кэш и снова открывает профиль.
    func clearCache(from id: WorkspaceSignedInScope.ID, presentationID: UUID) {
        guard let auth, !clearingCache, !isLoggingOut else { return }
        refresh(using: auth)
        guard presentation.id == presentationID, let target = selection.logoutTarget(from: id) else { return }
        clearingCache = true
        isRestoring = true
        Task {
            do {
                try await auth.clearCache(owner: target.owner, generation: target.generation)
            } catch {
                Self.log.error("Could not clear recoverable cache")
                cacheClearFailed = true
            }
            clearingCache = false
            openFailed = false
            openRequest = UUID()
        }
    }

    /// Передаёт выход только для владельца и поколения, показанных при нажатии.
    func signOut(from id: WorkspaceSignedInScope.ID, presentationID: UUID) {
        guard let auth, !isLoggingOut else { return }
        refresh(using: auth)
        guard presentation.id == presentationID, !hasPendingLogout, let target = selection.logoutTarget(from: id) else { return }
        startLogout(target, using: auth)
    }

    /// Повторяет очистку по свежему снимку того же владельца.
    func retryLogout() {
        guard let auth, !isLoggingOut else { return }
        let previous = logoutTarget ?? snapshots.first { $0.status == .signingOut }
        guard let previous else { return }
        refresh(using: auth)
        // После начала очистки поколение меняется. Старый активный вход повторять нельзя.
        let retry = snapshots.first { $0.owner == previous.owner && $0.status == .signingOut }
            ?? snapshots.first { $0 == previous }
        guard let retry else { return }
        startLogout(retry, using: auth)
    }

    /// Сразу убирает рабочий экран, пока Rust очищает сессию.
    private func startLogout(_ target: SessionSnapshot, using auth: MobileAuth) {
        logoutTarget = target
        isLoggingOut = true
        updatePresentation()
        dismissAccounts()
        resetAuthFlow(using: auth)
        Task { await logout(target, using: auth) }
    }

    /// Обновляет экран после команды, даже если подписка ещё ждёт пробуждения.
    private func restore(using auth: MobileAuth) async {
        do {
            try await auth.restore()
            guard self.auth === auth, !Task.isCancelled else { return }
            restoreCommandFailed = false
        } catch {
            guard self.auth === auth, !Task.isCancelled else { return }
            restoreCommandFailed = true
        }
        refresh(using: auth)
        initialRestorePending = false
        updatePresentation()
        isRestoring = false
    }

    /// При незавершённой очистке оставляет возможность повторить выход по свежему снимку.
    private func logout(_ target: SessionSnapshot, using auth: MobileAuth) async {
        var signedOut = false
        do {
            try await auth.logout(owner: target.owner, generation: target.generation)
            guard self.auth === auth else { return }
            logoutTarget = nil
            inactivity.remove(target.owner.accountId)
            signedOut = true
            Self.log.info("Confirmed sign out")
        } catch {
            guard self.auth === auth else { return }
            Self.log.error("Could not confirm sign out")
        }
        let needsFallback = signedOut && (preferredAccountID == nil || preferredAccountID == target.owner.accountId)
        if signedOut {
            do {
                preferredAccountID = try auth.preferredAccount()
            } catch {
                Self.log.error("Could not read saved account selection after sign out")
            }
        }
        refresh(using: auth)
        if needsFallback, preferredAccountID == nil, let fallback = selection.active {
            do {
                preferredAccountID = try auth.saveFallbackAccount(
                    owner: fallback.owner,
                    generation: fallback.generation
                )
                refresh(using: auth)
            } catch {
                Self.log.error("Could not save fallback account after sign out")
                selectionSaveFailed = true
            }
        }
        isLoggingOut = false
        enforceInactivity()
        updatePresentation()
    }

    /// Берёт последний снимок, чтобы задержанное уведомление не вернуло старый экран.
    private func refresh(using auth: MobileAuth) {
        guard let latest = try? auth.sessionSnapshot() else { return }
        snapshots = latest
        selection.update(latest, preferredAccountID: preferredAccountID)
        let accounts = inactivityAccounts
        if scenePhase == .active {
            inactivity.enterForeground(accounts: accounts, now: Date())
        } else if scenePhase == .background {
            inactivity.enterBackground(accounts: accounts, now: Date())
        }
        let currentIDs = Set(latest.map { scope(for: $0).id })
        labels = labels.filter { currentIDs.contains($0.key) }
        if let logoutTarget, !snapshots.contains(where: {
            $0.owner == logoutTarget.owner && ($0.status == .signingOut || $0 == logoutTarget)
        }) {
            self.logoutTarget = nil
        }
        if let addition, let id = addition.flow.signedInScopeID {
            var promoted = selection
            if promoted.promoteAdded(addition.id, scope: id), let target = promoted.active {
                if savePreferred(target, using: auth) {
                    selection = promoted
                    saveLabels(from: addition.flow, for: id)
                }
                dismissAccounts()
            } else if selection.addedRetryTarget(addition.id, scope: id, snapshots: latest) == nil {
                dismissAccounts()
            }
        }

        if let flow = authFlow, let id = flow.signedInScopeID,
           let session = selection.activeSessions.first(where: { scope(for: $0).id == id }) {
            saveLabels(from: flow, for: id)
            if addition == nil {
                savePreferred(session, using: auth)
                selection.select(session.owner)
            }
            resetAuthFlow(using: auth)
        }

        enforceInactivity()
        updatePresentation()
        if signedIn == nil, accountsPresented, addition == nil {
            dismissAccounts()
        }
    }

    /// Очищает старую форму. Её поздний ответ больше не меняет оболочку.
    private func resetAuthFlow(using auth: MobileAuth) {
        authFlow?.dismiss()
        let id = UUID()
        primaryFlowID = id
        authFlow = WorkspaceAuthCoordinator(worker: .live(auth: auth)) { [weak self, weak auth] in
            guard let self, let auth, self.auth === auth, primaryFlowID == id else { return }
            refresh(using: auth)
        }
    }

    /// Запоминает подписи только для поколения, подтверждённого снимком профиля.
    private func saveLabels(from flow: WorkspaceAuthCoordinator, for id: WorkspaceSignedInScope.ID) {
        labels[id] = .init(organization: flow.organizationName, project: flow.signedInProjectName)
    }
}
