import Foundation
import Observation

/// Мобильный интерфейс Auth. Живой адаптер выполняет синхронные вызовы Rust в фоне.
struct WorkspaceAuthWorker: Sendable {
    var checkOrganization: @Sendable (String) async throws -> OrganizationSettings
    var begin: @Sendable (String, String, String, String?) async throws -> LoginAttempt
    var complete: @Sendable (UInt64, String) async throws -> OwnerContext
    var cancel: @Sendable (UInt64) async -> Void
    var completeWithGeneration: (@Sendable (UInt64, String) async throws -> SessionSnapshot)? = nil

    /// Использует тот же профиль, из которого оболочка получает снимки сессий.
    static func live(auth: MobileAuth) -> Self {
        Self(
            checkOrganization: { address in
                try await Task.detached {
                    try checkOrganizationInCore(address)
                }.value
            },
            begin: { server, email, password, code in
                try await auth.beginLogin(server: server, login: email, password: password, otp: code)
            },
            complete: { attemptID, projectID in
                try await auth.completeLogin(attemptId: attemptID, projectId: projectID)
            },
            cancel: { attemptID in
                await Task.detached { auth.cancelLogin(attemptId: attemptID) }.value
            },
            completeWithGeneration: { attemptID, projectID in
                try await auth.completeLoginWithGeneration(attemptId: attemptID, projectId: projectID)
            }
        )
    }
}

/// Вызывает сгенерированный API вне области, где одноимённое поле хранит адаптер.
private func checkOrganizationInCore(_ address: String) throws -> OrganizationSettings {
    try checkOrganization(address: address)
}

/// Хранит состояние первого входа и связывает результаты Auth с активным экраном.
@MainActor
@Observable
final class WorkspaceAuthCoordinator {
    enum Route: Equatable {
        case organization
        case credentials
        case otp
        case projects
        case signedIn(OwnerContext)
    }

    enum OrganizationState: Equatable {
        case ready
        case checking
        case invalidAddress
        case unavailable
    }

    enum CredentialsState: Equatable {
        case ready
        case submitting
        case invalidCredentials
        case noProjects
        case unavailable
    }

    enum OTPState: Equatable {
        case ready
        case submitting
        case invalidCode
        case unavailable
    }

    enum ProjectState: Equatable {
        case ready
        case committing
        case unavailable
        case expired
        case unknownProject
        case restartRequired
    }

    private let worker: WorkspaceAuthWorker
    private let onSignIn: @MainActor () -> Void
    private var generation = UUID()
    private var checkedAddress: String?
    private var otpPassword: String?
    private var attempt: LoginAttempt?
    private var selectedProjectID: String?

    private(set) var route: Route = .organization
    private(set) var organizationOrigin: String?
    private(set) var organizationName: String?
    private(set) var signedInProjectName: String?
    private(set) var signedInScopeID: WorkspaceSignedInScope.ID?
    private(set) var organizationState: OrganizationState = .ready
    private(set) var credentialsState: CredentialsState = .ready
    private(set) var otpState: OTPState = .ready
    private(set) var projectState: ProjectState = .ready

    var address = "" {
        didSet {
            if organizationState == .checking, address != oldValue {
                generation = UUID()
            }
            if address != oldValue { organizationState = .ready }
        }
    }

    var email = "" {
        didSet {
            if credentialsState == .invalidCredentials { credentialsState = .ready }
        }
    }

    var password = "" {
        didSet {
            if credentialsState == .invalidCredentials { credentialsState = .ready }
        }
    }

    var otp = "" {
        didSet {
            if otpState == .invalidCode { otpState = .ready }
        }
    }

    var projects: [LoginProject] { attempt?.projects ?? [] }

    /// Сохранение сессии в ядре завершается до разрешения вернуться назад.
    var canGoBack: Bool {
        switch route {
        case .organization, .signedIn: false
        case .credentials, .otp: true
        case .projects: projectState != .committing
        }
    }

    init(worker: WorkspaceAuthWorker, onSignIn: @escaping @MainActor () -> Void = {}) {
        self.worker = worker
        self.onSignIn = onSignIn
    }

    /// Заполняет адрес готовой организации и убирает ошибку предыдущей проверки.
    func fillOrganizationAddress(_ origin: String) {
        guard route == .organization, organizationState != .checking else { return }
        address = origin
        checkedAddress = nil
        organizationState = .ready
    }

    /// Передаёт адрес ядру и открывает форму только для актуального запроса.
    @discardableResult
    func selectOrganization(_ address: String) -> Task<Void, Never>? {
        guard route == .organization, organizationState != .checking else { return nil }
        checkedAddress = address
        organizationState = .checking
        let request = generation
        return Task { [weak self, worker] in
            do {
                let organization = try await worker.checkOrganization(address)
                guard let self, generation == request else { return }
                organizationOrigin = organization.origin
                organizationName = organization.name
                organizationState = .ready
                route = .credentials
            } catch {
                guard let self, generation == request else { return }
                organizationState = (error as? OrganizationCheckError) == .InvalidAddress
                    ? .invalidAddress : .unavailable
            }
        }
    }

    /// Повторяет проверку выбранного адреса, в том числе готовой организации.
    @discardableResult
    func retryOrganization() -> Task<Void, Never>? {
        guard organizationState == .unavailable, let checkedAddress else { return nil }
        return selectOrganization(checkedAddress)
    }

    /// Убирает пароль из формы, пока Auth проверяет отправленный снимок.
    @discardableResult
    func submitCredentials(email: String, password: String) -> Task<Void, Never>? {
        guard route == .credentials, credentialsState != .submitting,
              let organizationOrigin,
              !email.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !password.isEmpty else { return nil }

        self.email = email
        self.password = ""
        credentialsState = .submitting
        return startLogin(server: organizationOrigin, email: email, password: password, code: nil)
    }

    /// Одноразовый код уходит в запрос и сразу удаляется из формы.
    @discardableResult
    func submitOTP() -> Task<Void, Never>? {
        guard route == .otp, otpState != .submitting, let organizationOrigin, let otpPassword,
              !otp.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }

        let code = otp
        otp = ""
        otpState = .submitting
        return startLogin(server: organizationOrigin, email: email, password: otpPassword, code: code)
    }

    /// Завершает только активную попытку. При временной ошибке проект можно подтвердить повторно.
    @discardableResult
    func selectProject(_ id: String) -> Task<Void, Never>? {
        guard route == .projects, projectState != .committing, let attempt else { return nil }
        selectedProjectID = id
        projectState = .committing
        let request = generation
        return Task { [weak self, worker] in
            do {
                let session = try await worker.completeWithGeneration?(attempt.attemptId, id)
                let owner: OwnerContext
                if let session {
                    owner = session.owner
                } else {
                    owner = try await worker.complete(attempt.attemptId, id)
                }
                guard let self, generation == request, self.attempt?.attemptId == attempt.attemptId
                else { return }
                signedInScopeID = session.map {
                    WorkspaceSignedInScope(context: owner, generation: $0.generation, projectName: nil).id
                }
                signedInProjectName = attempt.projects.first { $0.id == owner.projectId }?.name
                self.attempt = nil
                clearSecrets()
                email = ""
                selectedProjectID = nil
                projectState = .ready
                route = .signedIn(owner)
                onSignIn()
            } catch {
                guard let self, generation == request, self.attempt?.attemptId == attempt.attemptId
                else {
                    await worker.cancel(attempt.attemptId)
                    return
                }
                let failure = error as? LoginError
                switch failure {
                case .TemporarilyUnavailable, .WorkerUnavailable:
                    projectState = .unavailable
                case .UnknownProject:
                    selectedProjectID = nil
                    projectState = .unknownProject
                default:
                    self.attempt = nil
                    selectedProjectID = nil
                    clearSecrets()
                    projectState = failure == .AttemptUnavailable ? .expired : .restartRequired
                    await worker.cancel(attempt.attemptId)
                }
            }
        }
    }

    /// Повторяет подтверждение на той же попытке и с тем же проектом.
    @discardableResult
    func retryProject() -> Task<Void, Never>? {
        guard projectState == .unavailable, let selectedProjectID else { return nil }
        return selectProject(selectedProjectID)
    }

    /// Возврат с OTP или проекта требует заново ввести пароль.
    @discardableResult
    func goBack() -> Task<Void, Never>? {
        guard canGoBack else { return nil }
        if route == .credentials { return leaveOrganization() }
        let cancellation = discardAttempt()
        route = .credentials
        return cancellation
    }

    /// Закрывает форму и сбрасывает данные выбранной организации.
    @discardableResult
    func leaveOrganization() -> Task<Void, Never>? {
        guard canGoBack else { return nil }
        let cancellation = discardAttempt()
        email = ""
        organizationOrigin = nil
        organizationName = nil
        checkedAddress = nil
        organizationState = .ready
        route = .organization
        return cancellation
    }

    /// Пропускает старый ответ в UI только после проверки поколения.
    private func startLogin(server: String, email: String, password: String, code: String?)
        -> Task<Void, Never>
    {
        let request = generation
        return Task { [weak self, worker] in
            do {
                let pending = try await worker.begin(server, email, password, code)
                guard let self, generation == request else {
                    await worker.cancel(pending.attemptId)
                    return
                }
                clearSecrets()
                credentialsState = .ready
                otpState = .ready
                attempt = pending
                route = .projects
            } catch {
                guard let self, generation == request else { return }
                applyLoginError(error as? LoginError, password: password, sentCode: code != nil)
            }
        }
    }

    /// Переводит ошибки Auth в состояния текущей формы без текста сервера.
    private func applyLoginError(_ error: LoginError?, password: String, sentCode: Bool) {
        switch (error, sentCode) {
        case (.OtpRequired, false):
            otpPassword = password
            credentialsState = .ready
            otpState = .ready
            route = .otp
        case (.InvalidOtp, true), (.OtpRequired, true):
            otpState = .invalidCode
        case (.InvalidCredentials, _):
            clearSecrets()
            otpState = .ready
            credentialsState = .invalidCredentials
            route = .credentials
        case (.NoProjects, _):
            clearSecrets()
            otpState = .ready
            credentialsState = .noProjects
            route = .credentials
        case (_, true):
            otpState = .unavailable
        default:
            self.password = password
            credentialsState = .unavailable
        }
    }

    /// Закрывает форму и отзывает право на переход. Начатое сохранение завершает ядро.
    func dismiss() {
        if projectState == .committing {
            attempt = nil
        }
        _ = discardAttempt()
    }

    /// Смена экрана отнимает право обновлять UI и освобождает попытку ровно один раз.
    private func discardAttempt() -> Task<Void, Never>? {
        generation = UUID()
        clearSecrets()
        credentialsState = .ready
        otpState = .ready
        projectState = .ready
        selectedProjectID = nil
        guard let id = attempt?.attemptId else { return nil }
        attempt = nil
        return Task { [worker] in await worker.cancel(id) }
    }

    /// Сбрасывает секреты форм и пароль, необходимый для повтора OTP.
    private func clearSecrets() {
        password = ""
        otp = ""
        otpPassword = nil
    }
}
