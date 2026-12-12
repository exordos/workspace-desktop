import XCTest
@testable import Workspace

final class WorkspaceAccountSelectionTests: XCTestCase {
    /// Переключение использует проект и пользователя даже при совпадающем аккаунте.
    func testSwitchesBetweenFullOwnersAndKeepsSelectionAfterRefresh() {
        let a = snapshot()
        let b = snapshot(project: "other-project", user: "other-user")
        var selection = WorkspaceAccountSelection()
        selection.update([a, b])

        XCTAssertEqual(selection.active, a)
        XCTAssertTrue(selection.select(b.owner))
        XCTAssertEqual(selection.active, b)
        selection.update([a, b])
        XCTAssertEqual(selection.active, b)
        XCTAssertTrue(selection.select(a.owner))
        XCTAssertEqual(selection.active, a)
    }

    /// Обновление поколения сохраняет владельца и делает прежнюю кнопку выхода устаревшей.
    func testLogoutRequiresCurrentOwnerAndRenderedGeneration() {
        let a = snapshot()
        let refreshedA = snapshot(generation: 2)
        let b = snapshot(project: "other-project")
        var selection = WorkspaceAccountSelection()
        selection.update([a, b])
        XCTAssertEqual(selection.logoutTarget(from: scope(a)), a)

        selection.update([refreshedA, b])
        XCTAssertEqual(selection.selectedOwner, a.owner)
        XCTAssertEqual(selection.active, refreshedA)
        XCTAssertNil(selection.logoutTarget(from: scope(a)))
        XCTAssertEqual(selection.logoutTarget(from: scope(refreshedA)), refreshedA)

        selection.select(b.owner)
        XCTAssertNil(selection.logoutTarget(from: scope(refreshedA)))
        XCTAssertEqual(selection.logoutTarget(from: scope(b)), b)
    }

    /// Временная или завершённая сессия не открывает рабочий экран.
    func testUnavailableSessionFallsBackToFirstActiveSession() {
        let a = snapshot()
        let unavailableA = snapshot(status: .reauthenticationRequired, generation: 2)
        let b = snapshot(project: "other-project")
        let c = snapshot(project: "third-project")
        var selection = WorkspaceAccountSelection()
        selection.update([a, b, c])
        selection.update([unavailableA, b, c])

        XCTAssertEqual(selection.activeSessions, [b, c])
        XCTAssertEqual(selection.active, b)
        XCTAssertFalse(selection.select(a.owner))
        selection.update([unavailableA])
        XCTAssertNil(selection.selectedOwner)
        XCTAssertNil(selection.active)
    }

    /// Временный сбой удерживает подтверждённое поколение до восстановления той же сессии.
    func testTemporaryFailureRetainsOnlyAnAlreadyVisibleGeneration() {
        let a = snapshot()
        let temporaryA = snapshot(status: .temporarilyUnavailable)
        let nextTemporaryA = snapshot(status: .temporarilyUnavailable, generation: 2)
        let b = snapshot(project: "other-project")
        var selection = WorkspaceAccountSelection()
        selection.update([temporaryA])
        XCTAssertNil(selection.visible)

        selection.update([a])
        selection.update([temporaryA, b])
        XCTAssertEqual(selection.selectedOwner, a.owner)
        XCTAssertEqual(selection.visible, temporaryA)
        XCTAssertNil(selection.active)
        XCTAssertNil(selection.logoutTarget(from: scope(a)))

        selection.update([a, b])
        XCTAssertEqual(selection.visible, a)
        selection.update([nextTemporaryA, b])
        XCTAssertEqual(selection.visible, b)
    }

    /// Ответ после отмены оставляет добавленный аккаунт доступным для ручного выбора.
    func testCancelPreventsLatePromotionEvenWhenAddedAccountSortsFirst() {
        let a = snapshot()
        let b = snapshot(project: "other-project")
        var selection = WorkspaceAccountSelection()
        selection.update([a])
        let intent = selection.beginAdd()
        selection.cancelAdd(intent)
        selection.update([b, a])

        XCTAssertFalse(selection.promoteAdded(intent, scope: scope(b)))
        XCTAssertEqual(selection.active, a)
        XCTAssertEqual(selection.activeSessions, [b, a])
        XCTAssertTrue(selection.select(b.owner))
    }

    /// Переключение ждёт активной сессии именно от действующей попытки и поколения.
    func testOnlyCurrentAddIntentCanPromoteExactActiveGeneration() {
        let a = snapshot()
        let b = snapshot(project: "other-project", generation: 2)
        let restoringB = snapshot(project: "other-project", status: .restoring, generation: 2)
        let previousB = snapshot(project: "other-project")
        var selection = WorkspaceAccountSelection()
        selection.update([a, restoringB])

        let previousIntent = selection.beginAdd()
        let intent = selection.beginAdd()
        selection.cancelAdd(previousIntent)
        XCTAssertFalse(selection.promoteAdded(intent, scope: scope(b)))

        selection.update([a, b])
        XCTAssertFalse(selection.promoteAdded(previousIntent, scope: scope(b)))
        XCTAssertFalse(selection.promoteAdded(intent, scope: scope(previousB)))
        XCTAssertEqual(selection.active, a)
        XCTAssertTrue(selection.promoteAdded(intent, scope: scope(b)))
        XCTAssertEqual(selection.active, b)
        XCTAssertFalse(selection.promoteAdded(intent, scope: scope(a)))
    }

    /// После отзыва или замены поколения закрывает ожидание без смены аккаунта.
    func testAddedAccountOnlyWaitsForItsOwnTemporarilyUnavailableGeneration() {
        let a = snapshot()
        let b = snapshot(project: "other-project", generation: 2)
        let offline = snapshot(project: "other-project", status: .temporarilyUnavailable, generation: 2)
        let revoked = snapshot(project: "other-project", status: .reauthenticationRequired, generation: 2)
        let newer = snapshot(project: "other-project", generation: 3)
        var selection = WorkspaceAccountSelection()
        selection.update([a])
        let cancelled = selection.beginAdd()
        selection.cancelAdd(cancelled)
        let intent = selection.beginAdd()

        selection.update([a, offline])
        XCTAssertNil(selection.addedRetryTarget(cancelled, scope: scope(b), snapshots: [a, offline]))
        XCTAssertEqual(selection.addedRetryTarget(intent, scope: scope(b), snapshots: [a, offline]), offline)
        XCTAssertNil(selection.addedRetryTarget(intent, scope: scope(newer), snapshots: [a, offline]))
        XCTAssertFalse(selection.promoteAdded(intent, scope: scope(b)))
        XCTAssertEqual(selection.active, a)
        for latest in [[a, revoked], [a, newer], [a]] {
            selection.update(latest)
            XCTAssertFalse(selection.promoteAdded(intent, scope: scope(b)))
            XCTAssertNil(selection.addedRetryTarget(intent, scope: scope(b), snapshots: latest))
            XCTAssertEqual(selection.active, a)
        }
        selection.update([a, offline])
        XCTAssertEqual(selection.addedRetryTarget(intent, scope: scope(b), snapshots: [a, offline]), offline)
        selection.update([a, b])
        XCTAssertNil(selection.addedRetryTarget(intent, scope: scope(b), snapshots: [a, b]))
        XCTAssertTrue(selection.promoteAdded(intent, scope: scope(b)))
        XCTAssertEqual(selection.active, b)
        XCTAssertNil(selection.addedRetryTarget(intent, scope: scope(b), snapshots: [a, offline]))
    }

    /// Создаёт снимок той же формы, которую возвращает подписка профиля.
    private func snapshot(
        project: String = "default-project",
        user: String = "user",
        status: SessionStatus = .active,
        generation: UInt64 = 1
    ) -> SessionSnapshot {
        .init(
            owner: .init(
                accountId: "account",
                organizationId: "organization",
                server: "https://workspace.example",
                projectId: project,
                userId: user
            ),
            status: status,
            generation: generation
        )
    }

    /// Возвращает ключ корневого экрана для проверки действия из старого кадра.
    private func scope(_ snapshot: SessionSnapshot) -> WorkspaceSignedInScope.ID {
        WorkspaceSignedInScope(context: snapshot.owner, generation: snapshot.generation, projectName: nil).id
    }
}
