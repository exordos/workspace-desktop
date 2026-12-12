import XCTest
@testable import Workspace

@MainActor
final class WorkspaceCallVideoToggleTests: XCTestCase {
    func testStartingCallLeavesCameraOffWithoutCheckingPermission() {
        let permission = Permission(.granted)
        let model = WorkspaceCallVideoToggle(permission: permission) { _, _ in
            XCTFail("Камера меняется только по действию пользователя")
        }

        XCTAssertEqual(model.state, .off)
        _ = model.beginCall(id: "call")
        XCTAssertEqual(model.state, .off)
        XCTAssertEqual(permission.statusCount, 0)
        XCTAssertEqual(permission.requestCount, 0)
    }

    func testExplicitEnableRequestsAccessThenSendsVideoCommandsForSameCall() async {
        let permission = Permission(.undetermined)
        var commands: [Bool] = []
        let model = WorkspaceCallVideoToggle(permission: permission) { scope, enabled in
            XCTAssertEqual(scope.callID, "call")
            commands.append(enabled)
        }
        let call = model.beginCall(id: "call")

        let enable = await startEnable(model, for: call, permission: permission)
        XCTAssertEqual(model.state, .requestingPermission)
        XCTAssertTrue(commands.isEmpty)

        permission.complete(.granted)
        await enable.value
        XCTAssertEqual(model.state, .on)
        XCTAssertEqual(permission.requestCount, 1)
        XCTAssertEqual(commands, [true])

        await model.setVideoEnabled(false, for: call)
        XCTAssertEqual(model.state, .off)
        XCTAssertEqual(commands, [true, false])
    }

    func testDenialAndRestrictionLeaveCallWithoutVideoCommands() async {
        let permission = Permission(.undetermined)
        let model = WorkspaceCallVideoToggle(permission: permission) { _, _ in
            XCTFail("При отказе команда видео не отправляется")
        }
        let call = model.beginCall(id: "call")
        let enable = await startEnable(model, for: call, permission: permission)

        permission.complete(.denied)
        await enable.value
        XCTAssertEqual(model.state, .denied)

        permission.authorization = .restricted
        await model.setVideoEnabled(true, for: call)
        XCTAssertEqual(model.state, .restricted)
        XCTAssertEqual(permission.requestCount, 1)
    }

    func testLateGrantAfterEndingCallCannotEnableVideo() async {
        let permission = Permission(.undetermined)
        let model = WorkspaceCallVideoToggle(permission: permission) { _, _ in
            XCTFail("Звонок завершён")
        }
        let call = model.beginCall(id: "call")
        let enable = await startEnable(model, for: call, permission: permission)

        model.endCall(call)
        permission.complete(.granted)
        await enable.value
        XCTAssertEqual(model.state, .off)
    }

    func testLateGrantCannotEnableVideoInReplacementWithSameCallID() async {
        let permission = Permission(.undetermined)
        var enabledCalls: [WorkspaceCallVideoToggle.Scope] = []
        let model = WorkspaceCallVideoToggle(permission: permission) { scope, enabled in
            if enabled { enabledCalls.append(scope) }
        }
        let oldCall = model.beginCall(id: "call")
        let enable = await startEnable(model, for: oldCall, permission: permission)

        let newCall = model.beginCall(id: oldCall.callID)
        XCTAssertNotEqual(oldCall, newCall)
        model.endCall(oldCall)
        permission.complete(.granted)
        await enable.value
        XCTAssertEqual(model.state, .off)
        XCTAssertTrue(enabledCalls.isEmpty)

        await model.setVideoEnabled(true, for: newCall)
        XCTAssertEqual(model.state, .on)
        XCTAssertEqual(enabledCalls, [newCall])
        XCTAssertEqual(permission.requestCount, 1)
    }

    func testTurningVideoOffWhilePermissionIsPendingIgnoresLateGrant() async {
        let permission = Permission(.undetermined)
        let model = WorkspaceCallVideoToggle(permission: permission) { _, _ in
            XCTFail("Пользователь отменил включение камеры")
        }
        let call = model.beginCall(id: "call")
        let enable = await startEnable(model, for: call, permission: permission)

        await model.setVideoEnabled(false, for: call)
        permission.complete(.granted)
        await enable.value
        XCTAssertEqual(model.state, .off)
    }

    private func startEnable(
        _ model: WorkspaceCallVideoToggle,
        for scope: WorkspaceCallVideoToggle.Scope,
        permission: Permission
    ) async -> Task<Void, Never> {
        let requested = expectation(description: "Модель запросила доступ к камере")
        permission.onRequest = { requested.fulfill() }
        let task = Task { await model.setVideoEnabled(true, for: scope) }
        await fulfillment(of: [requested], timeout: 1)
        return task
    }

    private final class Permission: WorkspaceCameraPermission {
        var authorization: WorkspaceCameraAuthorization
        var onRequest: (() -> Void)?
        private(set) var statusCount = 0
        private(set) var requestCount = 0
        private var pending: CheckedContinuation<WorkspaceCameraAuthorization, Never>?

        init(_ authorization: WorkspaceCameraAuthorization) {
            self.authorization = authorization
        }

        func status() -> WorkspaceCameraAuthorization {
            statusCount += 1
            return authorization
        }

        func requestAccess() async -> WorkspaceCameraAuthorization {
            requestCount += 1
            return await withCheckedContinuation { continuation in
                pending = continuation
                onRequest?()
            }
        }

        func complete(_ authorization: WorkspaceCameraAuthorization) {
            self.authorization = authorization
            let request = pending
            pending = nil
            request?.resume(returning: authorization)
        }
    }
}
