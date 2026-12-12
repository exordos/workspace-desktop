import Foundation
import Observation

/// Состояние, которое показывает экран после запуска операции ядра.
enum WorkspaceScreenPhase<Value> {
    case loading
    case empty
    case error(any Error)
    case ready(Value)
}

/// Ведёт загрузку открытого маршрута и принимает ответы только для его текущего запроса.
@MainActor
@Observable
final class WorkspaceScreenLifecycle<RouteID: Equatable, Value> {
    typealias Load = @MainActor () async throws -> Value?

    private(set) var phase: WorkspaceScreenPhase<Value> = .empty

    @ObservationIgnored private var activeRoute: RouteID?
    @ObservationIgnored private var load: Load?
    @ObservationIgnored private var generation: UUID?
    @ObservationIgnored private var request: Task<Void, Never>?

    /// Открывает маршрут или заново загружает его при возврате на экран.
    @discardableResult
    func start(for route: RouteID, load: @escaping Load) -> Task<Void, Never> {
        activeRoute = route
        self.load = load
        return run(for: route, load: load)
    }

    /// Повторяет операцию для текущего маршрута с теми же входными данными.
    @discardableResult
    func retry(for route: RouteID) -> Task<Void, Never>? {
        guard activeRoute == route, let load else { return nil }
        return run(for: route, load: load)
    }

    /// Освобождает экран, если его маршрут всё ещё активен.
    func stop(for route: RouteID) {
        guard activeRoute == route else { return }
        stop()
    }

    /// Отменяет ожидание и освобождает маршрут при выходе или смене владельца.
    func stop() {
        activeRoute = nil
        load = nil
        generation = nil
        request?.cancel()
        request = nil
        phase = .empty
    }

    /// Запускает новую операцию и проверяет её актуальность после ответа ядра.
    private func run(for route: RouteID, load: @escaping Load) -> Task<Void, Never> {
        let generation = UUID()
        self.generation = generation
        request?.cancel()
        phase = .loading

        let request = Task { [weak self] in
            guard !Task.isCancelled else { return }

            let result: WorkspaceScreenPhase<Value>
            do {
                result = try await load().map(WorkspaceScreenPhase.ready) ?? .empty
            } catch {
                result = .error(error)
            }

            // Ядро может завершить операцию уже после отмены ожидания в Swift.
            guard let self, self.activeRoute == route, self.generation == generation else { return }
            self.request = nil
            guard !Task.isCancelled else { return }
            self.phase = result
        }
        self.request = request
        return request
    }
}
