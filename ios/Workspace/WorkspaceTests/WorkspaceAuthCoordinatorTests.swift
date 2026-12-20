import XCTest
@testable import Workspace

final class WorkspaceAuthCoordinatorTests: XCTestCase {
    @MainActor
    func testCredentialsAndProjectCommitReturnOwner() async throws {
        let fixture = AuthFixture()
        let coordinator = await credentials(using: fixture)
        let begin = try XCTUnwrap(coordinator.submitCredentials(email: "user", password: "example"))
        XCTAssertNil(coordinator.submitCredentials(email: "user", password: "example"))
        XCTAssertEqual(coordinator.password, "")
        await begin.value
        XCTAssertEqual(coordinator.route, .projects)
        XCTAssertEqual(coordinator.projects, AuthFixture.attempt.projects)

        let complete = try XCTUnwrap(coordinator.selectProject("project"))
        XCTAssertNil(coordinator.selectProject("project"))
        XCTAssertFalse(coordinator.canGoBack)
        coordinator.applyNavigationPath([.credentials])
        XCTAssertEqual(coordinator.navigationPath, [.credentials, .projects])
        XCTAssertNil(coordinator.goBack())
        XCTAssertNil(coordinator.leaveOrganization())
        await complete.value

        XCTAssertEqual(coordinator.route, .signedIn(AuthFixture.owner))
        XCTAssertEqual(coordinator.projects, [])
        XCTAssertEqual(coordinator.email, "")
        XCTAssertEqual(coordinator.navigationPath, [])
        XCTAssertEqual(WorkspaceSignedInScope(fixture: coordinator)?.projectName, "Project")
        XCTAssertEqual(WorkspaceSignedInScope(fixture: coordinator)?.id.owner.projectID, "project")
        let begins = await fixture.beginCalls
        let commits = await fixture.completeCalls
        XCTAssertEqual(begins.count, 1)
        XCTAssertEqual(commits, [.init(attemptID: 17, projectID: "project")])
    }

    @MainActor
    func testInvalidCredentialsAllowCorrection() async {
        let fixture = AuthFixture(begins: [.failure(.InvalidCredentials), .success(AuthFixture.attempt)])
        let coordinator = await credentials(using: fixture)
        await coordinator.submitCredentials(email: "user", password: "wrong")?.value

        XCTAssertEqual(coordinator.route, .credentials)
        XCTAssertEqual(coordinator.credentialsState, .invalidCredentials)
        XCTAssertEqual(coordinator.password, "")
        coordinator.password = "corrected"
        XCTAssertEqual(coordinator.credentialsState, .ready)
        await coordinator.submitCredentials(email: coordinator.email, password: coordinator.password)?.value
        XCTAssertEqual(coordinator.route, .projects)
    }

    @MainActor
    func testOTPRequiredAndInvalidCodeCanBeRetried() async throws {
        let fixture = AuthFixture(begins: [.failure(.OtpRequired), .failure(.InvalidOtp), .success(AuthFixture.attempt)])
        let coordinator = await credentials(using: fixture)
        await coordinator.submitCredentials(email: "user", password: "example")?.value
        XCTAssertEqual(coordinator.route, .otp)
        XCTAssertEqual(coordinator.password, "")

        coordinator.otp = "123456"
        let first = try XCTUnwrap(coordinator.submitOTP())
        XCTAssertEqual(coordinator.otp, "")
        XCTAssertNil(coordinator.submitOTP())
        await first.value
        XCTAssertEqual(coordinator.otpState, .invalidCode)
        coordinator.otp = "654321"
        XCTAssertEqual(coordinator.otpState, .ready)
        await coordinator.submitOTP()?.value

        XCTAssertEqual(coordinator.route, .projects)
        XCTAssertEqual(coordinator.otp, "")
        XCTAssertEqual(coordinator.password, "")
        await coordinator.selectProject("project")?.value
        XCTAssertEqual(coordinator.route, .signedIn(AuthFixture.owner))
        let inputs = await fixture.beginCalls
        XCTAssertEqual(inputs.map(\.otp), [nil, "123456", "654321"])
        XCTAssertTrue(inputs.allSatisfy { $0.password == "example" })
    }

    @MainActor
    func testLateBeginCancelsOnlyItsOwnAttemptAfterRestart() async throws {
        let gate = BeginGate()
        let nextAttempt = LoginAttempt(attemptId: 18, projects: AuthFixture.attempt.projects)
        let fixture = AuthFixture(begins: [.success(nextAttempt)])
        var worker = fixture.worker
        let begin = worker.begin
        worker.begin = { server, email, password, code in
            if email == "old" { return await gate.wait() }
            return try await begin(server, email, password, code)
        }
        let coordinator = WorkspaceAuthCoordinator(worker: worker)
        await coordinator.selectOrganization("example.org")?.value
        let late = try XCTUnwrap(coordinator.submitCredentials(email: "old", password: "example"))
        coordinator.leaveOrganization()
        XCTAssertEqual(coordinator.route, .organization)
        XCTAssertEqual(coordinator.password, "")

        await coordinator.selectOrganization("next.org")?.value
        await coordinator.submitCredentials(email: "new", password: "example")?.value
        await gate.release(AuthFixture.attempt)
        await late.value

        XCTAssertEqual(coordinator.route, .projects)
        let cancels = await fixture.cancellations
        XCTAssertEqual(cancels, [17])
        await coordinator.selectProject("project")?.value
        let commits = await fixture.completeCalls
        XCTAssertEqual(commits, [.init(attemptID: 18, projectID: "project")])
    }

    @MainActor
    func testBackFromProjectsCancelsAndClearsAttempt() async {
        let fixture = AuthFixture()
        let coordinator = await credentials(using: fixture)
        await coordinator.submitCredentials(email: "user", password: "example")?.value
        XCTAssertEqual(coordinator.navigationPath, [.credentials, .projects])
        await coordinator.goBack()?.value

        XCTAssertEqual(coordinator.route, .credentials)
        XCTAssertEqual(coordinator.navigationPath, [.credentials])
        XCTAssertEqual(coordinator.password, "")
        XCTAssertEqual(coordinator.projects, [])
        XCTAssertNil(coordinator.selectProject("project"))
        coordinator.leaveOrganization()
        let cancels = await fixture.cancellations
        XCTAssertEqual(cancels, [17])
    }

    @MainActor
    func testSystemBackClearsCredentialsAndOrganization() async {
        let coordinator = await credentials(using: AuthFixture())
        coordinator.email = "user"
        coordinator.password = "example"

        coordinator.applyNavigationPath([])

        XCTAssertEqual(coordinator.route, .organization)
        XCTAssertEqual(coordinator.navigationPath, [])
        XCTAssertEqual(coordinator.email, "")
        XCTAssertEqual(coordinator.password, "")
        XCTAssertNil(coordinator.organizationOrigin)
        XCTAssertNil(coordinator.organizationName)
    }

    @MainActor
    func testTemporaryCompleteFailureRetriesSameAttempt() async {
        let fixture = AuthFixture(completions: [.failure(.TemporarilyUnavailable), .success(AuthFixture.owner)])
        let coordinator = await credentials(using: fixture)
        await coordinator.submitCredentials(email: "user", password: "example")?.value
        await coordinator.selectProject("project")?.value

        XCTAssertEqual(coordinator.route, .projects)
        XCTAssertEqual(coordinator.projectState, .unavailable)
        XCTAssertEqual(coordinator.projects, AuthFixture.attempt.projects)

        await coordinator.retryProject()?.value
        XCTAssertEqual(coordinator.route, .signedIn(AuthFixture.owner))
        let commits = await fixture.completeCalls
        XCTAssertEqual(commits, Array(repeating: .init(attemptID: 17, projectID: "project"), count: 2))
    }

    @MainActor
    func testConsumedCompleteFailureRequiresNewSignIn() async {
        let fixture = AuthFixture(completions: [.failure(.Storage)])
        let coordinator = await credentials(using: fixture)
        await coordinator.submitCredentials(email: "user", password: "example")?.value
        await coordinator.selectProject("project")?.value

        XCTAssertEqual(coordinator.route, .projects)
        XCTAssertEqual(coordinator.projectState, .restartRequired)
        XCTAssertEqual(coordinator.projects, [])
        XCTAssertNil(coordinator.retryProject())
        XCTAssertNil(coordinator.selectProject("project"))

        await coordinator.goBack()?.value
        XCTAssertEqual(coordinator.route, .credentials)
        XCTAssertEqual(coordinator.password, "")
        let commits = await fixture.completeCalls
        XCTAssertEqual(commits, [.init(attemptID: 17, projectID: "project")])
    }

    @MainActor
    func testNoProjectsClearsCredentialsAndReturnsFromOTP() async {
        let fixture = AuthFixture(begins: [
            .failure(.NoProjects), .failure(.OtpRequired), .failure(.NoProjects),
        ])
        let coordinator = await credentials(using: fixture)
        await coordinator.submitCredentials(email: "user", password: "example")?.value

        XCTAssertEqual(coordinator.route, .credentials)
        XCTAssertEqual(coordinator.credentialsState, .noProjects)
        XCTAssertEqual(coordinator.password, "")
        XCTAssertEqual(coordinator.projects, [])

        await coordinator.submitCredentials(email: "user", password: "example")?.value
        XCTAssertEqual(coordinator.route, .otp)
        coordinator.otp = "123456"
        await coordinator.submitOTP()?.value

        XCTAssertEqual(coordinator.route, .credentials)
        XCTAssertEqual(coordinator.credentialsState, .noProjects)
        XCTAssertEqual(coordinator.password, "")
        XCTAssertEqual(coordinator.otp, "")
        XCTAssertEqual(coordinator.projects, [])
        XCTAssertNil(coordinator.submitOTP())
        let cancels = await fixture.cancellations
        XCTAssertEqual(cancels, [])
    }

    @MainActor
    func testOrganizationErrorAndRetryUseSelectedAddress() async {
        let fixture = AuthFixture(checks: [
            .failure(.InvalidAddress), .failure(.Unavailable),
            .success(.init(origin: "https://example.org", name: "Example Workspace")),
        ])
        let coordinator = WorkspaceAuthCoordinator(worker: fixture.worker)
        await coordinator.selectOrganization("wrong")?.value
        XCTAssertEqual(coordinator.organizationState, .invalidAddress)
        XCTAssertEqual(coordinator.route, .organization)
        await coordinator.selectOrganization("example.org")?.value
        XCTAssertEqual(coordinator.organizationState, .unavailable)
        await coordinator.retryOrganization()?.value
        XCTAssertEqual(coordinator.route, .credentials)
        XCTAssertEqual(coordinator.organizationOrigin, "https://example.org")
        XCTAssertEqual(coordinator.organizationName, "Example Workspace")
        let checks = await fixture.checkAddresses
        XCTAssertEqual(checks, ["wrong", "example.org", "example.org"])
    }

    @MainActor
    func testDefaultOrganizationFillsAddressAndClearsErrorWithoutChecking() async {
        let origin = "https://workspace.exordos.com"
        let fixture = AuthFixture(checks: [
            .failure(.Unavailable),
            .success(.init(origin: origin, name: "Exordos Core Public")),
        ])
        let coordinator = WorkspaceAuthCoordinator(worker: fixture.worker)
        coordinator.address = origin
        await coordinator.selectOrganization(coordinator.address)?.value
        XCTAssertEqual(coordinator.organizationState, .unavailable)

        coordinator.fillOrganizationAddress(origin)
        XCTAssertEqual(coordinator.address, origin)
        XCTAssertEqual(coordinator.organizationState, .ready)
        XCTAssertEqual(coordinator.route, .organization)
        let checksBeforeSubmit = await fixture.checkAddresses
        XCTAssertEqual(checksBeforeSubmit, [origin])

        await coordinator.selectOrganization(coordinator.address)?.value
        XCTAssertEqual(coordinator.route, .credentials)
        XCTAssertEqual(coordinator.organizationOrigin, origin)
        let checksAfterSubmit = await fixture.checkAddresses
        XCTAssertEqual(checksAfterSubmit, [origin, origin])
    }

    @MainActor
    private func credentials(using fixture: AuthFixture) async -> WorkspaceAuthCoordinator {
        let coordinator = WorkspaceAuthCoordinator(worker: fixture.worker)
        await coordinator.selectOrganization("example.org")?.value
        XCTAssertEqual(coordinator.route, .credentials)
        return coordinator
    }
}

/// Управляемые ответы и журнал вызовов для проверки сценария входа.
private actor AuthFixture {
    struct BeginCall {
        let password: String
        let otp: String?
    }

    struct CompleteCall: Equatable {
        let attemptID: UInt64
        let projectID: String
    }

    static let attempt = LoginAttempt(
        attemptId: 17,
        projects: [.init(id: "project", name: "Project", organizationId: "organization")]
    )
    static let owner = OwnerContext(
        accountId: "account", organizationId: "organization", server: "https://example.org",
        projectId: "project", userId: "user"
    )

    private var checks: [Result<OrganizationSettings, OrganizationCheckError>]
    private var begins: [Result<LoginAttempt, LoginError>]
    private var completions: [Result<OwnerContext, LoginError>]
    private(set) var beginCalls: [BeginCall] = []
    private(set) var completeCalls: [CompleteCall] = []
    private(set) var cancellations: [UInt64] = []
    private(set) var checkAddresses: [String] = []

    init(
        checks: [Result<OrganizationSettings, OrganizationCheckError>] = [],
        begins: [Result<LoginAttempt, LoginError>] = [.success(AuthFixture.attempt)],
        completions: [Result<OwnerContext, LoginError>] = [.success(AuthFixture.owner)]
    ) {
        self.checks = checks
        self.begins = begins
        self.completions = completions
    }

    nonisolated var worker: WorkspaceAuthWorker {
        WorkspaceAuthWorker(
            checkOrganization: { try await self.check($0) },
            begin: { _, _, password, code in try await self.begin(password: password, code: code) },
            complete: { try await self.complete(attemptID: $0, projectID: $1) },
            cancel: { await self.cancel($0) }
        )
    }

    private func check(_ address: String) throws -> OrganizationSettings {
        checkAddresses.append(address)
        return try checks.isEmpty ? .init(origin: "https://\(address)", name: "Example Workspace")
            : checks.removeFirst().get()
    }

    private func begin(password: String, code: String?) throws -> LoginAttempt {
        beginCalls.append(.init(password: password, otp: code))
        guard !begins.isEmpty else { throw LoginError.WorkerUnavailable }
        return try begins.removeFirst().get()
    }

    private func complete(attemptID: UInt64, projectID: String) throws -> OwnerContext {
        completeCalls.append(.init(attemptID: attemptID, projectID: projectID))
        guard !completions.isEmpty else { throw LoginError.WorkerUnavailable }
        return try completions.removeFirst().get()
    }

    private func cancel(_ attemptID: UInt64) {
        cancellations.append(attemptID)
    }
}

/// Возвращает ответ после ухода с экрана независимо от порядка запуска задач.
private actor BeginGate {
    private var result: LoginAttempt?
    private var waiter: CheckedContinuation<LoginAttempt, Never>?

    func wait() async -> LoginAttempt {
        if let result { return result }
        return await withCheckedContinuation { waiter = $0 }
    }

    func release(_ result: LoginAttempt) {
        self.result = result
        waiter?.resume(returning: result)
        waiter = nil
    }
}
