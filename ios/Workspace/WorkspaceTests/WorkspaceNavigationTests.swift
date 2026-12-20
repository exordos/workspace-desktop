import XCTest
@testable import Workspace

@MainActor
final class WorkspaceNavigationTests: XCTestCase {
    func testDestinationChecksAddressThroughCoreAndBackRestoresInput() async {
        let navigation = WorkspaceNavigation()
        navigation.address = "second.example"
        let route = navigation.openServerCheck(address: navigation.address)
        guard case .serverCheck(_, .launchProbe) = route else {
            return XCTFail("Маршрут должен сохранить источник перехода")
        }
        XCTAssertEqual(navigation.path, [route])

        await navigation.checkServer(for: route)
        assertOrigin(navigation.serverResult(for: route), equals: "https://second.example")

        navigation.path.removeLast()

        XCTAssertTrue(navigation.path.isEmpty)
        XCTAssertEqual(navigation.address, "second.example")
        XCTAssertNil(navigation.serverResult(for: route))
    }

    func testOwnerChangeClearsCompletedScreenContext() async {
        let navigation = WorkspaceNavigation()
        navigation.replaceOwner(owner("account-a", server: "https://one.example", project: "project-a"))
        navigation.address = "other.example"
        let oldRoute = navigation.openServerCheck(address: navigation.address)
        await navigation.checkServer(for: oldRoute)
        assertOrigin(navigation.serverResult(for: oldRoute), equals: "https://other.example")

        // У одного аккаунта могут быть разные проекты.
        let newOwner = owner("account-a", server: "https://one.example", project: "project-b")
        navigation.replaceOwner(newOwner)

        XCTAssertEqual(navigation.owner, newOwner)
        XCTAssertTrue(navigation.path.isEmpty)
        XCTAssertEqual(navigation.address, "https://one.example")
        XCTAssertNil(navigation.serverResult(for: oldRoute))
    }

    func testLateResponseAfterBackLeavesTheNewRouteIntact() async {
        let delayed = DelayedCheck(address: "one.example")
        let navigation = WorkspaceNavigation { address in await delayed.normalize(address) }
        let oldRoute = navigation.openServerCheck(address: "one.example")
        let oldRequest = Task { await navigation.checkServer(for: oldRoute) }
        await fulfillment(of: [delayed.started], timeout: 2)

        navigation.path.removeLast()
        let newRoute = navigation.openServerCheck(address: "two.example")
        await navigation.checkServer(for: newRoute)
        delayed.finish(.valid(origin: "https://one.example"))
        await oldRequest.value

        XCTAssertEqual(navigation.path, [newRoute])
        assertOrigin(navigation.serverResult(for: newRoute), equals: "https://two.example")
        XCTAssertNil(navigation.serverResult(for: oldRoute))
    }

    func testLateResponseAfterOwnerChangeDoesNotReplaceNewOwnersResult() async {
        let delayed = DelayedCheck(address: "one.example")
        let navigation = WorkspaceNavigation { address in await delayed.normalize(address) }
        navigation.replaceOwner(owner("account-a", server: "https://one.example", project: "project-a"))
        let oldRoute = navigation.openServerCheck(address: "one.example")
        let oldRequest = Task { await navigation.checkServer(for: oldRoute) }
        await fulfillment(of: [delayed.started], timeout: 2)

        let newOwner = owner("account-b", server: "https://two.example", project: "project-b")
        navigation.replaceOwner(newOwner)
        let newRoute = navigation.openServerCheck(address: navigation.address)
        await navigation.checkServer(for: newRoute)
        delayed.finish(.invalidServer)
        await oldRequest.value

        XCTAssertEqual(navigation.owner, newOwner)
        XCTAssertEqual(navigation.path, [newRoute])
        assertOrigin(navigation.serverResult(for: newRoute), equals: "https://two.example")
        XCTAssertNil(navigation.serverResult(for: oldRoute))
    }

    private func owner(_ account: String, server: String, project: String) -> WorkspaceNavigationOwner {
        WorkspaceNavigationOwner(
            accountID: account,
            organizationID: "organization",
            server: server,
            projectID: project,
            userID: "user"
        )
    }

    private func assertOrigin(
        _ result: ServerAddress?,
        equals expected: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        guard case .valid(let origin) = result else {
            return XCTFail("Ядро не вернуло адрес", file: file, line: line)
        }
        XCTAssertEqual(origin, expected, file: file, line: line)
    }
}

/// Откладывает ответ для указанного адреса. Остальные проверки зовут ядро.
@MainActor
private final class DelayedCheck {
    let started = XCTestExpectation(description: "Запрос проверки указанного адреса начал ждать ответ")
    private let address: String
    private var pending: CheckedContinuation<ServerAddress, Never>?

    init(address: String) {
        self.address = address
    }

    func normalize(_ address: String) async -> ServerAddress {
        guard address == self.address else { return normalizeServer(address: address) }
        return await withCheckedContinuation { continuation in
            pending = continuation
            started.fulfill()
        }
    }

    func finish(_ result: ServerAddress) {
        pending?.resume(returning: result)
        pending = nil
    }
}
