import Foundation
import XCTest
@testable import Workspace

@MainActor
final class WorkspacePushRegistrationTests: XCTestCase {
    private let appID = "com.exordos.workspace.desktop"

    private func session(_ id: String, _ generation: UInt64, status: SessionStatus = .active) -> SessionSnapshot {
        .init(owner: .init(accountId: id, organizationId: "org", server: "https://workspace.example",
                           projectId: "project", userId: id), status: status, generation: generation)
    }

    func testTokenGoesToEachActiveSessionAndOneFailureDoesNotBlockAnother() async throws {
        let push = WorkspacePushRegistration(applicationID: appID, environment: "development")
        var registrations = 0
        try await push.refresh(permission: { true }, register: { registrations += 1 })
        XCTAssertEqual(registrations, 1)
        let token = Data([0, 7, 255])
        push.receivedToken(token)
        let sessions = [session("a", 3), session("b", 6), session("c", 1, status: .signingOut)]
        let request = push.request(for: sessions)
        var calls: [String] = []
        var failures: [MobilePushRegistrationError] = []
        await push.reconcile(request) { owner, generation, app, delivery in
            calls.append(owner.accountId)
            XCTAssertEqual(app, self.appID)
            XCTAssertEqual(delivery, .apns(environment: .sandbox, token: token))
            if owner.accountId == "a" {
                XCTAssertEqual(generation, 3)
                throw MobilePushRegistrationError.Retryable
            }
            XCTAssertEqual(generation, 6)
            return .registered(registrationId: "b")
        } failure: { failures.append($0) }
        XCTAssertEqual(calls, ["a", "b"])
        XCTAssertEqual(failures, [.Retryable])
        push.receivedToken(token)
        XCTAssertEqual(push.request(for: sessions), request)
    }

    func testDenialRetiresRegistrationAndIgnoresLateToken() async throws {
        let push = WorkspacePushRegistration(applicationID: appID, environment: "development")
        try await push.refresh(permission: { true }, register: {})
        push.receivedToken(Data([1]))
        let sessions = [session("a", 1)]
        let stale = push.request(for: sessions)
        try await push.refresh(permission: { false }, register: { XCTFail("Permission denied") })
        push.receivedToken(Data([2]))
        push.registrationFailed()
        var results: [MobilePushDelivery] = []
        for request in [stale, push.request(for: sessions)] {
            await push.reconcile(request) { _, _, _, delivery in
                results.append(delivery)
                return .permissionDenied
            } failure: { _ in XCTFail() }
        }
        XCTAssertEqual(results, [.denied])
    }

    func testRotationStopsOldDeliveryAndReconcilesCurrentGeneration() async throws {
        let push = WorkspacePushRegistration(applicationID: appID, environment: "production")
        try await push.refresh(permission: { true }, register: {})
        push.receivedToken(Data([1]))
        let request = push.request(for: [session("a", 1), session("b", 2)])
        var generations: [UInt64] = []
        await push.reconcile(request) { _, generation, _, _ in
            generations.append(generation)
            push.receivedToken(Data([2]))
            throw MobilePushRegistrationError.StaleSession
        } failure: { _ in XCTFail() }
        await push.reconcile(push.request(for: [session("b", 3)])) { _, generation, _, delivery in
            generations.append(generation)
            XCTAssertEqual(delivery, .apns(environment: .production, token: Data([2])))
            return .registered(registrationId: "b")
        } failure: { _ in XCTFail() }
        XCTAssertEqual(generations, [1, 3])
    }

    func testPermissionArrivingAfterResetCannotRegisterForAnotherLogin() async throws {
        let push = WorkspacePushRegistration(applicationID: appID, environment: "development")
        try await push.refresh(permission: {
            push.reset()
            return true
        }, register: { XCTFail("Permission belongs to the previous login") })
        push.receivedToken(Data([1]))
        await push.reconcile(push.request(for: [session("b", 2)])) { _, _, _, _ in
            XCTFail("The new login must wait for its own permission check")
            return .serverDisabled
        } failure: { _ in XCTFail() }
    }

    func testRegistrationFailureAndMissingEnvironmentDoNotRevokeDevice() async throws {
        for environment in ["development", "invalid"] {
            let push = WorkspacePushRegistration(applicationID: appID, environment: environment)
            try await push.refresh(permission: { true }, register: {
                XCTAssertEqual(environment, "development")
            })
            push.receivedToken(Data([1]))
            if environment == "development" { push.registrationFailed() }
            await push.reconcile(push.request(for: [session("a", 1)])) { _, _, _, _ in
                XCTFail("No valid APNs response")
                return .serverDisabled
            } failure: { _ in XCTFail() }
        }
    }

    #if os(iOS)
    func testAppProvidesLocalizedFallbackAndSigningEnvironment() {
        let key = "workspace_push_new_message"
        XCTAssertNotEqual(Bundle.main.localizedString(forKey: key, value: nil, table: nil), key)
        XCTAssertEqual(Bundle.main.bundleIdentifier, appID)
        let environment = Bundle.main.object(forInfoDictionaryKey: "WorkspaceAPNSEnvironment") as? String
        XCTAssertTrue(environment == "development" || environment == "production")
    }
    #endif
}
