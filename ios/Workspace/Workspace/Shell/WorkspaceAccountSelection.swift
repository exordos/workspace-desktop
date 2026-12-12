import Foundation

/// Выбирает видимый аккаунт из снимков одного профиля Rust.
struct WorkspaceAccountSelection {
    private(set) var activeSessions: [SessionSnapshot] = [] // Активные сессии в порядке ядра.
    private(set) var selectedOwner: OwnerContext? // Полный контекст, выбранный в оболочке.
    private(set) var visible: SessionSnapshot? // Последний видимый снимок, включая временный сбой.
    private var addIntent: UUID? // Действующая попытка добавить организацию.

    /// Возвращает текущий снимок, включая поколение для маршрута и подписок.
    var active: SessionSnapshot? {
        activeSessions.first { $0.owner == selectedOwner }
    }

    /// Обновляет список и сохраняет текущий контекст при временном сбое той же сессии.
    mutating func update(_ snapshots: [SessionSnapshot], preferredAccountID: String? = nil) {
        activeSessions = snapshots.filter { $0.status == .active }
        if addIntent != nil {
            // До подтверждения формы виден только прежний вход. При замене проекта
            // в том же слоте старое поколение уже нельзя показывать.
            visible = visible.flatMap { previous in
                snapshots.first {
                    $0.owner == previous.owner && $0.generation == previous.generation &&
                        ($0.status == .active || $0.status == .temporarilyUnavailable)
                }
            }
            return
        }

        let preferred = snapshots.first { $0.owner.accountId == preferredAccountID }
        if let preferred, preferred.status == .active {
            visible = preferred
            selectedOwner = preferred.owner
        } else if visible == nil, let preferred,
                  preferred.status == .restoring || preferred.status == .signingOut {
            // Ждём завершения восстановления или выхода сохранённого входа.
            return
        } else if let active {
            visible = active
        } else if let previous = visible, let unavailable = snapshots.first(where: {
            $0.owner == previous.owner && $0.generation == previous.generation && $0.status == .temporarilyUnavailable
        }) {
            visible = unavailable
        } else {
            visible = activeSessions.first
            selectedOwner = visible?.owner
        }
    }

    /// Выбирает доступного владельца по полному контексту.
    @discardableResult
    mutating func select(_ owner: OwnerContext) -> Bool {
        guard let session = activeSessions.first(where: { $0.owner == owner }) else { return false }
        selectedOwner = owner
        visible = session
        addIntent = nil
        return true
    }

    /// Находит активную сессию, показанную в строке переключателя.
    func switchTarget(from id: WorkspaceSignedInScope.ID) -> SessionSnapshot? {
        activeSessions.first { scopeID(for: $0) == id }
    }

    /// Выдаёт цель выхода, только пока на экране тот же владелец и поколение.
    func logoutTarget(from id: WorkspaceSignedInScope.ID) -> SessionSnapshot? {
        guard let active, scopeID(for: active) == id else { return nil }
        return active
    }

    /// Открывает новую попытку с отдельным идентификатором.
    mutating func beginAdd() -> UUID {
        let id = UUID()
        addIntent = id
        return id
    }

    /// Снимает разрешение на переключение для закрытой формы.
    mutating func cancelAdd(_ id: UUID) {
        guard addIntent == id else { return }
        addIntent = nil
    }

    /// Выбирает результат действующей формы после подтверждения поколения снимком.
    @discardableResult
    mutating func promoteAdded(_ id: UUID, scope: WorkspaceSignedInScope.ID) -> Bool {
        guard addIntent == id,
              let session = activeSessions.first(where: { scopeID(for: $0) == scope }) else {
            return false
        }
        selectedOwner = session.owner
        visible = session
        addIntent = nil
        return true
    }

    /// Возвращает цель повтора, если действующая форма ждёт это поколение.
    func addedRetryTarget(
        _ id: UUID,
        scope: WorkspaceSignedInScope.ID,
        snapshots: [SessionSnapshot]
    ) -> SessionSnapshot? {
        guard addIntent == id else { return nil }
        return snapshots.first {
            $0.status == .temporarilyUnavailable && scopeID(for: $0) == scope
        }
    }

    /// Использует тот же ключ, который оболочка передаёт рабочим разделам.
    private func scopeID(for session: SessionSnapshot) -> WorkspaceSignedInScope.ID {
        WorkspaceSignedInScope(
            context: session.owner,
            generation: session.generation,
            projectName: nil
        ).id
    }
}
