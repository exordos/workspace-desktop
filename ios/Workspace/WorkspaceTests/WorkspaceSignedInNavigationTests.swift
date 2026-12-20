import SwiftUI
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceSignedInNavigationTests: XCTestCase {
    private let sections: [WorkspaceSignedInSection] = [.messenger, .calendar, .mail, .profile]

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
