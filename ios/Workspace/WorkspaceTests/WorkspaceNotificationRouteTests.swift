import Foundation
import XCTest
@testable import Workspace

final class WorkspaceNotificationRouteTests: XCTestCase {
    private let now = Date(timeIntervalSinceReferenceDate: 1_000)

    /// Холодное нажатие ждёт готовности стека и разрешений для точной темы.
    func testColdTopicWaitsForStackAndAuthorization() {
        let scope = makeScope()
        let stream = UUID(uuidString: "00000000-0000-0000-0000-000000000001")!
        let topic = UUID(uuidString: "00000000-0000-0000-0000-000000000002")!
        let route = WorkspaceHistoryRoute(scopeID: scope, streamID: stream, topicID: topic)
        var router = WorkspaceNotificationRouter()
        router.receive(makeIntent(route), in: .restoring, now: now)
        XCTAssertNil(router.takeDestination(in: .restoring, now: now, authorize: unexpectedAuthorization))
        XCTAssertNil(router.takeDestination(in: .synchronizing(scope), now: now, authorize: unexpectedAuthorization))
        XCTAssertNil(router.takeDestination(in: .ready(scope), now: now) {
            XCTAssertEqual($0, route)
            return .pending
        })

        XCTAssertEqual(router.takeDestination(in: .ready(scope), now: now) {
            XCTAssertEqual($0.conversation, .topic(streamID: stream, topicID: topic))
            return .allowed(title: "Current topic")
        }, .init(route: route, title: "Current topic"))
        XCTAssertNil(router.takeDestination(in: .ready(scope), now: now, authorize: unexpectedAuthorization))
    }

    /// Повтор доставки до и после открытия личного чата не добавляет второй переход.
    func testWarmDirectConsumesDeliveryOnce() {
        let scope = makeScope()
        let chat = WorkspaceChatListRow.ID(rawValue: "direct-a")
        let route = WorkspaceHistoryRoute(scopeID: scope, chatID: chat)
        let intent = makeIntent(route)
        var router = WorkspaceNotificationRouter()
        router.receive(intent, in: .ready(scope), now: now)
        router.receive(intent, in: .ready(scope), now: now)
        XCTAssertEqual(router.takeDestination(in: .ready(scope), now: now) {
            XCTAssertEqual($0.conversation, .direct(chat))
            return .allowed(title: "Current direct chat")
        }, .init(route: route, title: "Current direct chat"))

        router.receive(intent, in: .ready(scope), now: now)
        XCTAssertNil(router.takeDestination(in: .ready(scope), now: now, authorize: unexpectedAuthorization))
    }

    /// Чужое нажатие не вытесняет ожидающий переход текущего аккаунта.
    func testOtherAccountCannotReplacePendingTap() {
        let scope = makeScope()
        let route = makeDirectRoute(scope)
        let otherRoute = makeDirectRoute(makeScope(account: "account-b"))
        var router = WorkspaceNotificationRouter()
        router.receive(makeIntent(route), in: .synchronizing(scope), now: now)
        router.receive(makeIntent(otherRoute, serial: 2), in: .synchronizing(scope), now: now)

        XCTAssertEqual(router.takeDestination(in: .ready(scope), now: now) {
            XCTAssertEqual($0, route)
            return .allowed(title: "Current chat")
        }, .init(route: route, title: "Current chat"))
    }

    /// Восстановление другого владельца или поколения удаляет ожидающий переход.
    func testColdTapDiscardsOnAnyScopeMismatch() {
        let scope = makeScope()
        let intent = makeIntent(makeDirectRoute(scope))
        for otherScope in [
            makeScope(account: "account-b"), makeScope(organization: "organization-b"),
            makeScope(server: "https://other.example"), makeScope(project: "project-b"),
            makeScope(user: "user-b"), makeScope(generation: 2)
        ] {
            var router = WorkspaceNotificationRouter()
            router.receive(intent, in: .restoring, now: now)
            XCTAssertNil(router.takeDestination(in: .synchronizing(otherScope), now: now, authorize: unexpectedAuthorization))
            XCTAssertNil(router.takeDestination(in: .ready(scope), now: now, authorize: unexpectedAuthorization))
        }
    }

    /// Утрата сессии или разрешения удаляет нажатие даже при последующем восстановлении доступа.
    func testSessionAndConversationRevocationDiscardPending() {
        let scope = makeScope()
        let intent = makeIntent(makeDirectRoute(scope))
        var router = WorkspaceNotificationRouter()
        router.receive(intent, in: .synchronizing(scope), now: now)
        XCTAssertNil(router.takeDestination(in: .inactive, now: now, authorize: unexpectedAuthorization))
        router.receive(intent, in: .ready(scope), now: now)
        XCTAssertNil(router.takeDestination(in: .ready(scope), now: now, authorize: unexpectedAuthorization))

        router.receive(makeIntent(intent.route, serial: 2), in: .ready(scope), now: now)
        XCTAssertNil(router.takeDestination(in: .ready(scope), now: now) {
            XCTAssertEqual($0, intent.route)
            return .denied
        })
        XCTAssertNil(router.takeDestination(in: .ready(scope), now: now, authorize: unexpectedAuthorization))
    }

    /// Срок проверяется и при приёме, и после холодной синхронизации.
    func testExpiredTapNeverOpens() {
        let scope = makeScope()
        let intent = makeIntent(makeDirectRoute(scope))
        var router = WorkspaceNotificationRouter()
        router.receive(intent, in: .restoring, now: now)
        XCTAssertNil(router.takeDestination(in: .ready(scope), now: intent.expiresAt, authorize: unexpectedAuthorization))
        router.receive(intent, in: .ready(scope), now: intent.expiresAt)
        XCTAssertNil(router.takeDestination(in: .ready(scope), now: intent.expiresAt, authorize: unexpectedAuthorization))
    }

    /// Явно отмечает обращение за разрешением для недоступного перехода.
    private func unexpectedAuthorization(_ route: WorkspaceHistoryRoute) -> WorkspaceNotificationRouter.Authorization {
        XCTFail("Unexpected request to authorize a notification route")
        return .denied
    }

    /// Создаёт адрес личного чата для синтетического владельца.
    private func makeDirectRoute(_ scope: WorkspaceSignedInScope.ID) -> WorkspaceHistoryRoute {
        .init(scopeID: scope, chatID: .init(rawValue: "direct-a"))
    }

    /// Создаёт стабильное нажатие с известным сроком действия.
    private func makeIntent(_ route: WorkspaceHistoryRoute, serial: UInt8 = 1) -> WorkspaceNotificationIntent {
        .init(deliveryID: UUID(uuid: (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, serial)),
              route: route, expiresAt: now.addingTimeInterval(60))
    }

    /// Собирает точную область сессии, позволяя менять каждую часть отдельно.
    private func makeScope(
        account: String = "account-a",
        organization: String = "organization-a",
        server: String = "https://workspace.example",
        project: String = "project-a",
        user: String = "user-a",
        generation: UInt64 = 1
    ) -> WorkspaceSignedInScope.ID {
        .init(
            owner: .init(accountID: account, organizationID: organization, server: server, projectID: project, userID: user),
            generation: generation
        )
    }
}
