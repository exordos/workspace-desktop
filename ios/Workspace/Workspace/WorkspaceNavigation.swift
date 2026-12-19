import Foundation
import Observation

/// Место, из которого открыт переход.
enum WorkspaceRouteOrigin: Hashable {
    case launchProbe
}

/// Маршрут передаёт идентификатор перехода и источник.
enum WorkspaceRoute: Hashable {
    case serverCheck(id: UUID, origin: WorkspaceRouteOrigin)
}

/// Идентификаторы контекста, возвращённые ядром после выбора проекта.
struct WorkspaceNavigationOwner: Hashable, Sendable {
    let accountID: String
    let organizationID: String
    let server: String
    let projectID: String
    let userID: String
}

/// Хранит путь SwiftUI и данные экранов текущего владельца.
@MainActor
@Observable
final class WorkspaceNavigation {
    private struct ServerCheck {
        let route: WorkspaceRoute
        let address: String
    }

    private enum ServerCheckError: Error {
        case invalidAddress
    }

    private let initialAddress: String
    private let normalize: @MainActor (String) async -> ServerAddress
    private let lifecycle = WorkspaceScreenLifecycle<WorkspaceRoute, String>()
    private var serverCheck: ServerCheck?

    private(set) var owner: WorkspaceNavigationOwner?
    var address: String

    init(
        initialAddress: String = "demo.example",
        normalize: @escaping @MainActor (String) async -> ServerAddress = { address in
            // Синхронный вызов Rust выполняется вне главного актора.
            await Task.detached { normalizeServer(address: address) }.value
        }
    ) {
        self.initialAddress = initialAddress
        self.address = initialAddress
        self.normalize = normalize
    }

    /// Программный переход создаёт контекст. Системный Back освобождает его.
    var path: [WorkspaceRoute] {
        get { serverCheck.map { [$0.route] } ?? [] }
        set {
            if newValue.isEmpty {
                lifecycle.stop()
                serverCheck = nil
            }
        }
    }

    /// Открывает проверку со снимком адреса, введённого на исходном экране.
    @discardableResult
    func openServerCheck(address: String) -> WorkspaceRoute {
        lifecycle.stop()
        let route = WorkspaceRoute.serverCheck(id: UUID(), origin: .launchProbe)
        serverCheck = ServerCheck(route: route, address: address)
        return route
    }

    /// Заменяет окружение экрана при выборе владельца или запуске новой сессии.
    func replaceOwner(_ owner: WorkspaceNavigationOwner?) {
        self.owner = owner
        path = []
        address = owner?.server ?? initialAddress
    }

    /// Возвращает состояние загрузки только для открытого перехода.
    func serverPhase(for route: WorkspaceRoute) -> WorkspaceScreenPhase<String> {
        guard serverCheck?.route == route else { return .empty }
        return lifecycle.phase
    }

    /// Возвращает типизированный ответ ядра для открытого перехода.
    func serverResult(for route: WorkspaceRoute) -> ServerAddress? {
        switch serverPhase(for: route) {
        case .ready(let origin): .valid(origin: origin)
        case .error: .invalidServer
        case .loading, .empty: nil
        }
    }

    /// Проверяет снимок адреса при появлении целевого экрана.
    func checkServer(for route: WorkspaceRoute) async {
        guard let check = serverCheck, check.route == route, !Task.isCancelled else { return }
        let request = lifecycle.start(for: route) { [normalize] in
            switch await normalize(check.address) {
            case .valid(let origin): return origin
            case .invalidServer: throw ServerCheckError.invalidAddress
            }
        }
        await withTaskCancellationHandler {
            await request.value
        } onCancel: {
            request.cancel()
        }
    }

    /// Запускает повтор со снимком адреса текущего перехода.
    func retryServerCheck(for route: WorkspaceRoute) {
        lifecycle.retry(for: route)
    }

    /// Останавливает запрос исчезнувшего экрана, если его маршрут ещё активен.
    func stop(for route: WorkspaceRoute) {
        lifecycle.stop(for: route)
    }
}

/// Шаги формы. OTP и проект возвращают к учётным данным.
enum WorkspaceAuthDestination: Hashable {
    case credentials
    case otp
    case projects
}

extension WorkspaceAuthCoordinator {
    /// Путь SwiftUI выводится из состояния входа и не хранит данные формы.
    var navigationPath: [WorkspaceAuthDestination] {
        switch route {
        case .organization, .signedIn: []
        case .credentials: [.credentials]
        case .otp: [.credentials, .otp]
        case .projects: [.credentials, .projects]
        }
    }

    /// Системный Back использует ту же очистку, что и кнопки экранов.
    func applyNavigationPath(_ path: [WorkspaceAuthDestination]) {
        let current = navigationPath
        guard canGoBack, !current.isEmpty, path == Array(current.dropLast()) else { return }
        goBack()
    }
}

/// Данные корневого экрана и ключ состояния SwiftUI для одного поколения сессии.
struct WorkspaceSignedInScope: Identifiable {
    struct ID: Hashable, Sendable {
        let owner: WorkspaceNavigationOwner
        let generation: UInt64
    }

    let id: ID
    let projectName: String

    /// Связывает контекст ядра с отображаемым именем проекта, если оно уже известно форме.
    init(context: OwnerContext, generation: UInt64, projectName: String?) {
        id = .init(owner: .init(
            accountID: context.accountId,
            organizationID: context.organizationId,
            server: context.server,
            projectID: context.projectId,
            userID: context.userId
        ), generation: generation)
        self.projectName = projectName ?? context.projectId
    }

    /// Экран с фикстурой не открывает системный профиль.
    @MainActor
    init?(fixture coordinator: WorkspaceAuthCoordinator) {
        guard case let .signedIn(context) = coordinator.route else { return nil }
        self.init(context: context, generation: 0, projectName: coordinator.signedInProjectName)
    }
}
