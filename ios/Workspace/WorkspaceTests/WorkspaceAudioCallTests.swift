import Foundation
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceAudioCallTests: XCTestCase {
    func testOutgoingRequiresConfirmationAndOnlyRetriesMedia() async {
        let context = Context()
        context.model.proposeOutgoing(to: context.target)
        XCTAssertEqual(context.model.phase, .confirmOutgoing)
        XCTAssertTrue(context.controller.targets.isEmpty)
        XCTAssertTrue(context.media.rooms.isEmpty)

        context.media.failNextJoin = true
        await context.model.accept()
        XCTAssertEqual(context.model.phase, .failed(.mediaUnavailable))
        XCTAssertEqual(context.controller.targets, [context.target])
        XCTAssertEqual(context.media.rooms, ["outgoing-room"])

        await context.model.retry()
        await context.model.accept()
        XCTAssertEqual(context.controller.targets, [context.target])
        XCTAssertEqual(context.media.rooms, ["outgoing-room", "outgoing-room"])
        XCTAssertEqual(context.model.phase, .active(.init()))
    }

    func testUnconfirmedDeliveryDoesNotJoinOrResendOnRetry() async {
        let context = Context()
        context.controller.shouldFail = true
        context.model.proposeOutgoing(to: context.target)
        await context.model.accept()
        await context.model.retry()
        XCTAssertEqual(context.model.phase, .failed(.invitationUnconfirmed))
        XCTAssertEqual(context.controller.targets, [context.target])
        XCTAssertTrue(context.media.rooms.isEmpty)
    }

    func testIncomingRejectsOtherOwnerGenerationAndPeerAndDeclinesWithoutJoining() {
        let context = Context()
        let owner = context.target.scope.owner
        let otherOwner = WorkspaceNavigationOwner(
            accountID: owner.accountID, organizationID: "different-org", server: owner.server,
            projectID: owner.projectID, userID: owner.userID
        )
        let otherGeneration = WorkspaceSignedInScope.ID(owner: owner, generation: 2)
        let otherScope = WorkspaceSignedInScope.ID(owner: otherOwner, generation: 1)
        XCTAssertFalse(context.model.present(context.invitation(target: .init(scope: otherGeneration, peerID: "peer"))))
        XCTAssertFalse(context.model.present(context.invitation(target: .init(scope: otherScope, peerID: "peer"))))
        XCTAssertFalse(context.model.present(context.invitation(target: .init(scope: context.target.scope, peerID: "other"))))
        XCTAssertFalse(context.model.present(context.invitation(sender: owner.userID)))
        XCTAssertTrue(context.model.present(context.invitation()))
        XCTAssertEqual(context.model.phase, .incoming)
        XCTAssertFalse(context.model.present(context.invitation()))
        context.model.close()
        XCTAssertEqual(context.model.phase, .ended)
        XCTAssertFalse(context.model.present(context.invitation()))
        XCTAssertTrue(context.controller.targets.isEmpty)
        XCTAssertTrue(context.media.rooms.isEmpty)
    }

    func testIncomingPermissionInterruptionRouteAndEnd() async {
        let context = Context()
        context.permission.access = .denied
        XCTAssertTrue(context.model.present(context.invitation()))
        await context.model.accept()
        XCTAssertEqual(context.model.phase, .failed(.microphoneDenied))
        XCTAssertTrue(context.media.rooms.isEmpty)

        context.permission.access = .granted
        await context.model.retry()
        XCTAssertTrue(context.controller.targets.isEmpty)
        XCTAssertEqual(context.media.rooms, ["incoming-room"])
        context.model.toggleMute()
        context.model.selectRoute(.speaker)
        XCTAssertEqual(context.model.phase, .active(.init(muted: true, route: .speaker)))

        context.media.audio.interrupted = true
        context.media.emit(.audioChanged(context.media.audio))
        context.model.toggleMute()
        context.model.selectRoute(.receiver)
        XCTAssertEqual(context.model.phase, .active(.init(muted: true, route: .speaker, interrupted: true)))

        context.media.audio.interrupted = false
        context.media.emit(.audioChanged(context.media.audio))
        XCTAssertEqual(context.model.phase, .active(.init(muted: true, route: .speaker)))
        context.media.emit(.ended)
        XCTAssertEqual(context.model.phase, .ended)
        XCTAssertEqual(context.media.left.count, 1)
        context.media.emit(.audioChanged(.init()))
        XCTAssertEqual(context.model.phase, .ended)
    }

    func testCloseInsideConfirmationPreventsLateJoin() async {
        let context = Context()
        context.controller.onConfirm = { context.model.close() }
        context.model.proposeOutgoing(to: context.target)
        await context.model.accept()
        XCTAssertEqual(context.model.phase, .ended)
        XCTAssertTrue(context.media.rooms.isEmpty)
    }

    func testCloseInsideJoinReleasesMediaAndIgnoresLateEvents() async {
        let context = Context()
        context.media.onJoin = { context.model.close() }
        XCTAssertTrue(context.model.present(context.invitation()))
        await context.model.accept()
        XCTAssertEqual(context.model.phase, .ended)
        XCTAssertEqual(context.media.left, context.media.joined)
        XCTAssertEqual(context.media.left.count, 1)
        context.media.emit(.failed)
        XCTAssertEqual(context.model.phase, .ended)
    }

    @MainActor
    private struct Context {
        let target: WorkspaceAudioCallTarget
        let model: WorkspaceAudioCallModel
        let controller = Controller()
        let permission = Permission()
        let media = Media()

        init() {
            let owner = WorkspaceNavigationOwner(
                accountID: "account", organizationID: "org", server: "https://workspace.example",
                projectID: "project", userID: "me"
            )
            target = .init(scope: .init(owner: owner, generation: 1), peerID: "peer")
            model = WorkspaceAudioCallModel(
                target: target, callerName: "Peer", controller: controller, permission: permission, media: media
            )
        }

        func invitation(target: WorkspaceAudioCallTarget? = nil, sender: String = "peer") -> WorkspaceAudioCallInvitation {
            .init(target: target ?? self.target, messageID: "message", senderID: sender, room: "incoming-room")
        }
    }

    private final class Controller: WorkspaceAudioCallController {
        var targets: [WorkspaceAudioCallTarget] = []
        var shouldFail = false
        var onConfirm: (() -> Void)?

        func confirmInvitation(to target: WorkspaceAudioCallTarget) async throws -> String {
            targets.append(target)
            onConfirm?()
            onConfirm = nil
            if shouldFail { throw TestFailure.unavailable }
            return "outgoing-room"
        }
    }

    private final class Permission: WorkspaceMicrophonePermission {
        var access = WorkspaceMicrophoneAccess.granted
        func request() async -> Bool { access == .granted }
    }

    private final class Media: WorkspaceAudioCallMedia {
        var rooms: [String] = []
        var joined: [UUID] = []
        var left: [UUID] = []
        var audio = WorkspaceAudioCallAudio()
        var failNextJoin = false
        var onJoin: (() -> Void)?
        private var onEvent: (@MainActor (WorkspaceAudioCallMediaEvent) -> Void)?

        func join(
            room: String,
            id: UUID,
            onEvent: @escaping @MainActor (WorkspaceAudioCallMediaEvent) -> Void
        ) async throws -> WorkspaceAudioCallAudio {
            rooms.append(room)
            joined.append(id)
            self.onEvent = onEvent
            onJoin?()
            onJoin = nil
            if failNextJoin {
                failNextJoin = false
                throw TestFailure.unavailable
            }
            return audio
        }

        func setMuted(_ muted: Bool, id: UUID) {
            audio.muted = muted
            emit(.audioChanged(audio))
        }

        func setRoute(_ route: WorkspaceAudioCallRoute, id: UUID) {
            audio.route = route
            emit(.audioChanged(audio))
        }

        func leave(id: UUID) { left.append(id) }

        func emit(_ event: WorkspaceAudioCallMediaEvent) { onEvent?(event) }
    }

    private enum TestFailure: Error { case unavailable }
}

final class WorkspaceCallIdentityTests: XCTestCase {
    /// Одна встреча в разных поколениях не считается текущим звонком.
    func testIdentityIncludesSessionGeneration() {
        let owner = WorkspaceNavigationOwner(
            accountID: "account", organizationID: "org", server: "https://example.com",
            projectID: "project", userID: "user"
        )
        let first = WorkspaceCallIdentity(id: "meet", scope: .init(owner: owner, generation: 1))
        let next = WorkspaceCallIdentity(id: "meet", scope: .init(owner: owner, generation: 2))
        XCTAssertNotEqual(first, next)
        XCTAssertEqual(first, WorkspaceCallIdentity(id: "meet", scope: .init(owner: owner, generation: 1)))
    }
}
