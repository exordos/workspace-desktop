import SwiftUI
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceSignedInNavigationTests: XCTestCase {
    private let sections: [WorkspaceSignedInSection] = [.messenger, .calendar, .mail, .profile]

    /// Фон учитывается для всех входов, а срок каждого зависит от его настроек.
    func testInactivityTracksUnselectedAccountsAndPreservesExpiredDeadline() {
        let suite = "inactivity-test-\(UUID())"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(6, forKey: "workspace.user.a.idleHours")
        defaults.set(12, forKey: "workspace.user.b.idleHours")
        defaults.set(0, forKey: "workspace.user.c.idleHours")
        let tracker = WorkspaceAccountInactivity(defaults: defaults)
        let start = Date(timeIntervalSince1970: 1_000)
        tracker.enterBackground(accounts: ["a", "b", "c"], now: start)
        let resumed = start.addingTimeInterval(6 * 3_600)
        tracker.enterForeground(accounts: ["a", "b", "c"], now: resumed)
        XCTAssertTrue(tracker.isExpired("a", now: resumed))
        XCTAssertFalse(tracker.isExpired("b", now: resumed.addingTimeInterval(24 * 3_600)))
        XCTAssertFalse(tracker.isExpired("c", now: resumed))
        tracker.enterBackground(accounts: ["a", "b"], now: resumed)
        XCTAssertTrue(tracker.isExpired("a", now: resumed))
        XCTAssertFalse(tracker.isExpired("b", now: resumed))
        tracker.remove("a")
        XCTAssertFalse(tracker.isExpired("a", now: resumed))
    }

    /// После перехода в календарь мессенджер открывает тот же маршрут.
    func testReturningToMessengerPreservesItsPath() {
        var navigation = WorkspaceSignedInNavigation(scopeID: scopeID(), sections: sections)
        navigation.select(.messenger)
        var path = NavigationPath()
        path.append("conversation")
        navigation.setPath(path, for: .messenger)

        navigation.select(.calendar)
        XCTAssertEqual(navigation.selection, .calendar)
        XCTAssertTrue(navigation.path(for: .calendar).isEmpty)

        navigation.select(.messenger)
        XCTAssertEqual(navigation.selection, .messenger)
        XCTAssertEqual(navigation.path(for: .messenger), path)
    }

    /// Возврат из фона пробуждает профиль один раз и сохраняет путь к разговору.
    func testReturningFromBackgroundKeepsTheSelectedConversation() {
        let scope = scopeID()
        var navigation = WorkspaceSignedInNavigation(scopeID: scope, sections: sections)
        navigation.select(.messenger)
        var path = NavigationPath()
        path.append("conversation")
        navigation.setPath(path, for: .messenger)

        var recovery = WorkspaceForegroundRecovery()
        var wakes = 0
        for phase: ScenePhase in [.active, .inactive, .active, .background, .inactive] {
            recovery.update(phase) { wakes += 1 }
        }
        XCTAssertEqual(wakes, 0)
        recovery.update(.active) { wakes += 1 }
        recovery.update(.active) { wakes += 1 }
        XCTAssertEqual(wakes, 1)

        navigation = navigation.scoped(to: scope, sections: sections)
        XCTAssertEqual(navigation.selection, .messenger)
        XCTAssertEqual(navigation.path(for: .messenger), path)
        path.removeLast()
        navigation.setPath(path, for: .messenger)
        XCTAssertTrue(navigation.path(for: .messenger).isEmpty)
    }

    /// Смена аккаунта, организации, проекта или поколения убирает старые маршруты.
    func testChangingScopeStartsAtTheFirstAvailableSection() {
        var navigation = WorkspaceSignedInNavigation(scopeID: scopeID(), sections: sections)
        navigation.select(.messenger)
        var path = NavigationPath()
        path.append("private conversation")
        navigation.setPath(path, for: .messenger)

        for newScopeID in [
            scopeID(account: "account-b"),
            scopeID(organization: "organization-b"),
            scopeID(project: "project-b"),
            scopeID(generation: 2)
        ] {
            let newNavigation = navigation.scoped(to: newScopeID, sections: sections)
            XCTAssertEqual(newNavigation.selection, .messenger)
            XCTAssertTrue(newNavigation.path(for: .messenger).isEmpty)
        }
    }

    /// Закрытие доступа убирает вкладку и очищает её путь до повторного открытия.
    func testRemovingSelectedSectionClearsItsPath() {
        let id = scopeID()
        var navigation = WorkspaceSignedInNavigation(scopeID: id, sections: sections)
        navigation.select(.messenger)
        var path = NavigationPath()
        path.append("closed conversation")
        navigation.setPath(path, for: .messenger)

        navigation = navigation.scoped(to: id, sections: [.calendar, .mail, .profile])
        navigation.select(.messenger)
        XCTAssertEqual(navigation.selection, .calendar)

        navigation = navigation.scoped(to: id, sections: sections)
        XCTAssertTrue(navigation.path(for: .messenger).isEmpty)
    }

    /// Формирует владельца без открытия профиля или сетевого запроса.
    private func scopeID(
        account: String = "account-a",
        organization: String = "organization-a",
        project: String = "project-a",
        generation: UInt64 = 1
    ) -> WorkspaceSignedInScope.ID {
        .init(
            owner: .init(
                accountID: account,
                organizationID: organization,
                server: "https://workspace.example",
                projectID: project,
                userID: "user"
            ),
            generation: generation
        )
    }
}
