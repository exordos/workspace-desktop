import Foundation
import Observation
import SwiftUI

/// Оболочка приложения открывает системный профиль до показа формы входа.
struct WorkspaceSessionRoot: View {
    @Environment(\.scenePhase) private var scenePhase
    @State private var foreground = WorkspaceForegroundRecovery()
    @State private var session = WorkspaceSessionCoordinator()

    var body: some View {
        Group {
            if session.openFailed {
                status(error("Couldn’t open your Workspace profile", retry: session.retryOpen))
            } else if session.isLoggingOut {
                status(.loading(title: String(localized: "Signing out")))
            } else if let context = session.signedIn {
                signedIn(context.scope, auth: context.auth, owner: context.owner)
            } else if session.hasPendingLogout {
                status(error("Couldn’t finish signing out", retry: session.retryLogout))
            } else if session.isRestoring {
                status(.loading(title: String(localized: "Restoring your session")))
            } else if session.restoreFailed {
                status(error("Couldn’t restore your session", retry: session.retryRestore))
            } else if let coordinator = session.authFlow {
                WorkspaceAuthFlow(coordinator: coordinator, needsReauthentication: session.needsReauthentication)
            }
        }
        .sheet(isPresented: Binding(
            get: { session.accountsPresented },
            set: { if !$0 { session.dismissAccounts() } }
        )) {
            accounts
        }
        .onChange(of: scenePhase, initial: true) { _, phase in
            foreground.update(phase, wake: session.wakeRealtime)
        }
        .onOpenURL(perform: session.receiveTopicLink)
        .task(id: session.openRequest) { await session.run() }
    }

    /// Показывает ошибку рядом с рабочими разделами, сохраняя их текущий экран.
    private func signedIn(_ scope: WorkspaceSignedInScope, auth: MobileAuth, owner: OwnerContext) -> some View {
        WorkspaceSignedInContent(
            scope: scope,
            chatSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            historySource: { .live(auth: auth, owner: owner, route: $0) },
            folderSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            mailSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            calendarSource: .live(auth: auth, owner: owner, generation: scope.id.generation),
            sections: [.messenger, .calendar, .mail, .project],
            topicLinkID: session.topicLinks.requestID(for: scope.id),
            takeTopicLink: { id, folders in session.takeTopicLink(id, scopeID: scope.id, folders: folders) },
            onSignOut: session.canSignOut(from: scope.id) ? { session.signOut(from: scope.id) } : nil,
            onShowAccounts: session.showAccounts
        )
        .safeAreaInset(edge: .top, spacing: 0) {
            if session.hasPendingLogout {
                recoveryBanner("Couldn’t finish signing out", retrying: false, retry: session.retryLogout)
            } else if session.needsVisibleSessionRetry {
                recoveryBanner("Workspace connection interrupted", retrying: session.isRestoring) {
                    session.retryVisibleSession(scope.id)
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
    private var accounts: some View {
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
                        status(.loading(title: String(localized: "Confirming your session")))
                    }
                } else {
                    WorkspaceAuthFlow(coordinator: addition.flow)
                        .id(addition.id)
                }
            } else {
                WorkspaceAccountSwitcher(
                    rows: session.accountRows,
                    selectedID: session.selectedOwner,
                    onSelect: session.selectAccount,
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
    private func error(_ title: String.LocalizationValue, retry: @escaping () -> Void)
        -> WorkspaceScreenStatus.State
    {
        .error(
            title: String(localized: title),
            message: nil,
            retryTitle: String(localized: "Try again"),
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

/// Хранит состояние оболочки. Право открыть проект определяет только снимок Rust.
@MainActor
@Observable
private final class WorkspaceSessionCoordinator {
    private(set) var openRequest = UUID()
    private(set) var openFailed = false
    private(set) var isRestoring = true
    private(set) var isLoggingOut = false
    private(set) var authFlow: WorkspaceAuthCoordinator?

    private(set) var topicLinks = WorkspaceTopicLinkInbox()
    private var initialRestorePending = true
    private var auth: MobileAuth?
    private var snapshots: [SessionSnapshot] = []
    private var restoreCommandFailed = false
    private var logoutTarget: SessionSnapshot?
    private var selection = WorkspaceAccountSelection()
    private var primaryFlowID = UUID()
    private var labels: [WorkspaceSignedInScope.ID: AccountLabels] = [:]
    private(set) var accountsPresented = false
    private(set) var addition: Addition?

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
        folders: WorkspaceFolderChannelModel
    ) -> WorkspaceFolderChannelTopicSelection? {
        guard let context = signedIn, context.scope.id == scopeID, !isLoggingOut else { return nil }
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
    private func updateTopicLinkSession() {
        topicLinks.update(topicLinkSession)
    }

    var accountRows: [WorkspaceAccountSwitcher.Row] {
        let rows: [WorkspaceAccountSwitcher.Row] = selection.activeSessions.map { snapshot in
            let scope = scope(for: snapshot)
            let host = URL(string: snapshot.owner.server)?.host ?? snapshot.owner.server
            return .init(
                id: snapshot.owner,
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
            let user = row.id.userId
            let distinctUser = matches.filter { $0.id.userId == user }.count == 1
            var labeled = row
            labeled.subtitle = "\(project) · \(distinctUser ? user : row.id.accountId)"
            return labeled
        }
    }

    var needsVisibleSessionRetry: Bool {
        selection.visible?.status == .temporarilyUnavailable
    }

    /// Открывает список только вместе с подтверждённой оболочкой.
    func showAccounts() {
        guard signedIn != nil else { return }
        accountsPresented = true
    }

    /// Отменяет намерение даже при системном закрытии листа жестом.
    func dismissAccounts() {
        if let addition {
            selection.cancelAdd(addition.id)
            addition.flow.dismiss()
            self.addition = nil
        }
        accountsPresented = false
    }

    /// Повторно проверяет наличие выбранного аккаунта по актуальному снимку.
    func selectAccount(_ owner: OwnerContext) {
        guard accountsPresented, let auth else { return }
        refresh(using: auth)
        if selection.select(owner) {
            updateTopicLinkSession()
            dismissAccounts()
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
        logoutTarget != nil || snapshots.contains { $0.status == .signingOut }
    }

    /// Возвращает данные для разделов и их подписок из одного подтверждённого снимка.
    var signedIn: (scope: WorkspaceSignedInScope, auth: MobileAuth, owner: OwnerContext)? {
        guard let auth, let visible = selection.visible,
              logoutTarget?.owner != visible.owner else { return nil }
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
            let profile = try await Task.detached {
                try MobileAuth(
                    applicationSupportPath: URL.applicationSupportDirectory.path,
                    cachesPath: URL.cachesDirectory.path
                )
            }.value
            defer { profile.close() }
            guard !Task.isCancelled, request == openRequest else { return }

            let subscription = try profile.subscribeToSessions()
            auth = profile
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
            authFlow?.dismiss()
            authFlow = nil
            snapshots = []
            logoutTarget = nil
            selection = WorkspaceAccountSelection()
            labels = [:]
            isLoggingOut = false
            initialRestorePending = false
            updateTopicLinkSession()
            openFailed = !Task.isCancelled
        } catch {
            guard !Task.isCancelled, request == openRequest else { return }
            openFailed = true
            initialRestorePending = false
            updateTopicLinkSession()
        }
    }

    /// Передаёт сигнал текущему профилю без пересоздания экрана и подписок.
    func wakeRealtime() {
        try? auth?.wakeRealtime()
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
    func retryVisibleSession(_ id: WorkspaceSignedInScope.ID) {
        guard let auth, !isRestoring else { return }
        refresh(using: auth)
        guard let target = selection.visible, target.status == .temporarilyUnavailable,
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

    /// Передаёт выход только для владельца и поколения, показанных при нажатии.
    func signOut(from id: WorkspaceSignedInScope.ID) {
        guard let auth, !isLoggingOut else { return }
        refresh(using: auth)
        guard !hasPendingLogout, let target = selection.logoutTarget(from: id) else { return }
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
        updateTopicLinkSession()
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
        updateTopicLinkSession()
        isRestoring = false
    }

    /// При незавершённой очистке оставляет возможность повторить выход по свежему снимку.
    private func logout(_ target: SessionSnapshot, using auth: MobileAuth) async {
        do {
            try await auth.logout(owner: target.owner, generation: target.generation)
            guard self.auth === auth else { return }
            logoutTarget = nil
        } catch {
            guard self.auth === auth else { return }
        }
        refresh(using: auth)
        isLoggingOut = false
    }

    /// Берёт последний снимок, чтобы задержанное уведомление не вернуло старый экран.
    private func refresh(using auth: MobileAuth) {
        guard let latest = try? auth.sessionSnapshot() else { return }
        snapshots = latest
        selection.update(latest)
        let currentIDs = Set(latest.map { scope(for: $0).id })
        labels = labels.filter { currentIDs.contains($0.key) }
        if let logoutTarget, !snapshots.contains(where: {
            $0.owner == logoutTarget.owner && ($0.status == .signingOut || $0 == logoutTarget)
        }) {
            self.logoutTarget = nil
        }
        if let addition, let id = addition.flow.signedInScopeID {
            if selection.promoteAdded(addition.id, scope: id) {
                saveLabels(from: addition.flow, for: id)
                dismissAccounts()
            } else if selection.addedRetryTarget(addition.id, scope: id, snapshots: latest) == nil {
                dismissAccounts()
            }
        }

        if let flow = authFlow, let id = flow.signedInScopeID,
           let session = selection.activeSessions.first(where: { scope(for: $0).id == id }) {
            saveLabels(from: flow, for: id)
            if addition == nil { selection.select(session.owner) }
            resetAuthFlow(using: auth)
        }

        updateTopicLinkSession()
        if signedIn == nil, accountsPresented {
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
