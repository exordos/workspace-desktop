import Foundation

/// Проверенное намерение открыть разговор после нажатия на уведомление.
struct WorkspaceNotificationIntent {
    let deliveryID: UUID // Стабильный локальный ключ одной доставки до истечения срока.
    let route: WorkspaceHistoryRoute // Владелец, поколение сессии и точный адрес разговора.
    let expiresAt: Date // Момент, с которого переход теряет силу.

    // Адаптер доставки сможет создать намерение после проверки доставки для этой
    // установки и привязки к поколению сессии. Сейчас его создают только фикстуры.
}

/// Ждёт готовности навигации и перед переходом запрашивает актуальный доступ к разговору.
struct WorkspaceNotificationRouter {
    /// Текущее состояние сессии и стека Messenger.
    enum Session {
        case restoring // Владелец ещё неизвестен при холодном запуске.
        case inactive // Пользователь вышел или сессия отозвана.
        case synchronizing(WorkspaceSignedInScope.ID) // Владелец известен, стек ещё не готов.
        case ready(WorkspaceSignedInScope.ID) // Стек текущего владельца готов к переходу.

        /// Проверяет, допустимо ли ещё ждать открытия маршрута.
        fileprivate func canKeep(_ scopeID: WorkspaceSignedInScope.ID) -> Bool {
            switch self {
            case .restoring: true
            case .inactive: false
            case .synchronizing(let current), .ready(let current): current == scopeID
            }
        }
    }

    /// Результат проверки разрешений ядра для точного адреса разговора.
    enum Authorization {
        case pending // Разрешения владельца ещё загружаются.
        case denied // Доступ владельца или разговора отсутствует.
        case allowed(title: String) // Доступ подтверждён, название получено из текущего каталога.
    }

    private var pending: WorkspaceNotificationIntent? // Последнее подходящее нажатие.
    private var seen: [UUID: Date] = [:] // Уже принятые ключи до окончания срока доставки.

    /// Запоминает новое нажатие, если оно подходит текущей сессии.
    mutating func receive(_ intent: WorkspaceNotificationIntent, in session: Session, now: Date) {
        seen = seen.filter { $0.value > now }
        discardInvalidPending(in: session, now: now)
        guard intent.expiresAt > now, seen[intent.deliveryID] == nil else { return }
        seen[intent.deliveryID] = intent.expiresAt
        guard session.canKeep(intent.route.scopeID) else { return }
        pending = intent
    }

    /// При смене сессии или готовности возвращает не более одного перехода для текущего стека.
    mutating func takeDestination(
        in session: Session,
        now: Date,
        authorize: (WorkspaceHistoryRoute) -> Authorization
    ) -> WorkspaceChatDestination? {
        discardInvalidPending(in: session, now: now)
        guard case .ready = session, let pending else { return nil }

        // Разрешение проверяется сейчас: наличие сообщения в кэше не подтверждает доступ.
        switch authorize(pending.route) {
        case .pending:
            return nil
        case .denied:
            self.pending = nil
            return nil
        case .allowed(let title):
            self.pending = nil
            return .init(route: pending.route, title: title)
        }
    }

    /// Убирает просроченное нажатие и нажатие для сессии, которую стек уже сменил.
    private mutating func discardInvalidPending(in session: Session, now: Date) {
        guard let pending else { return }
        if pending.expiresAt <= now || !session.canKeep(pending.route.scopeID) {
            self.pending = nil
        }
    }
}
