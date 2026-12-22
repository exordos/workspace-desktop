import Foundation
import Observation
import OSLog

/// Состояние календаря и открытой встречи для одного поколения сеанса.
@MainActor
@Observable
final class WorkspaceCalendarModel {
    enum DayState {
        case loading
        case ready([WorkspaceCalendarEvent])
        case denied
        case failed
    }

    enum EventState {
        case loading
        case ready(WorkspaceCalendarEvent)
        case missing
        case denied
        case failed
    }

    /// Одно открытие карточки с привязкой к снимку дня.
    struct Selection: Hashable {
        let eventID: WorkspaceCalendarEvent.ID
        let dayAttempt: UUID
        let presentation: UUID
    }

    let calendar: Calendar
    private let scopeID: WorkspaceSignedInScope.ID
    let source: WorkspaceCalendarSource
    private static let log = Logger(subsystem: "com.exordos.workspace", category: "Calendar")

    @ObservationIgnored private var dayOperation: UUID?
    @ObservationIgnored private var detailOperation: UUID?

    private(set) var day: Date
    private(set) var dayAttempt = UUID()
    private(set) var dayState = DayState.loading
    private(set) var selection: Selection?
    private(set) var detailAttempt = UUID()
    private(set) var eventState = EventState.loading

    init(
        scopeID: WorkspaceSignedInScope.ID,
        source: WorkspaceCalendarSource,
        initialDate: Date,
        calendar: Calendar
    ) {
        self.scopeID = scopeID
        self.source = source
        self.calendar = calendar
        day = calendar.startOfDay(for: initialDate)
    }

    /// Переходит на соседнюю календарную дату, включая дни со сменой времени.
    func moveDay(by offset: Int) {
        guard let next = calendar.date(byAdding: .day, value: offset, to: day),
              !calendar.isDate(next, inSameDayAs: day) else { return }
        day = calendar.startOfDay(for: next)
        restartDay()
    }

    /// Повторяет загрузку выбранного дня после временной ошибки.
    func retryDay() {
        guard case .failed = dayState else { return }
        restartDay()
    }

    /// Обновляет повестку после сохранения события.
    func eventSaved() {
        restartDay()
    }

    /// Закрывает карточку и запускает новое чтение, привязанное к дате.
    private func restartDay() {
        closeEvent()
        dayState = .loading
        dayAttempt = UUID()
    }

    /// Загружает интервал от начала дня до начала следующего дня в локальном поясе.
    func loadDay(attempt: UUID) async {
        guard !Task.isCancelled, attempt == dayAttempt, case .loading = dayState else { return }
        guard scopeID == source.scopeID else {
            dayState = .denied
            return
        }
        guard let interval = calendar.dateInterval(of: .day, for: day) else {
            dayState = .failed
            return
        }

        let operation = UUID()
        dayOperation = operation
        Self.log.debug("Calendar day started op_id=\(operation, privacy: .public)")
        defer { Self.log.debug("Calendar day finished op_id=\(operation, privacy: .public)") }
        do {
            let events = try await source.loadDay(interval)
            guard acceptsDay(attempt, operation: operation) else { return }
            dayState = .ready(events)
        } catch {
            guard acceptsDay(attempt, operation: operation), !(error is CancellationError) else { return }
            dayState = losesAccess(error) ? .denied : .failed
        }
    }

    /// Открывает только событие, видимое на текущем снимке дня.
    func openEvent(_ id: WorkspaceCalendarEvent.ID) {
        guard case let .ready(events) = dayState, events.contains(where: { $0.id == id }) else { return }
        selection = Selection(eventID: id, dayAttempt: dayAttempt, presentation: UUID())
        restartEvent()
    }

    /// Убирает результат карточки вместе с её маршрутом.
    func closeEvent() {
        selection = nil
        restartEvent()
    }

    /// Повторяет чтение карточки после временной ошибки.
    func retryEvent() {
        guard selection != nil, case .failed = eventState else { return }
        restartEvent()
    }

    private func restartEvent() {
        eventState = .loading
        detailAttempt = UUID()
    }

    /// Сверяет доступ к карточке через источник и отбрасывает запоздавшие ответы.
    func loadEvent(_ route: Selection, attempt: UUID) async {
        guard !Task.isCancelled, selection == route, detailAttempt == attempt,
              route.dayAttempt == dayAttempt, case .loading = eventState,
              case let .ready(events) = dayState,
              let event = events.first(where: { $0.id == route.eventID }) else { return }

        let operation = UUID()
        detailOperation = operation
        Self.log.debug("Calendar event started op_id=\(operation, privacy: .public)")
        defer { Self.log.debug("Calendar event finished op_id=\(operation, privacy: .public)") }
        do {
            let detail: WorkspaceCalendarEvent?
            if let loadDetail = event.loadDetail {
                detail = try await loadDetail()
            } else {
                detail = event
            }
            guard acceptsEvent(route, attempt: attempt, operation: operation) else { return }
            if let detail {
                eventState = detail.id == route.eventID ? .ready(detail) : .failed
            } else {
                eventState = .missing
            }
        } catch {
            guard acceptsEvent(route, attempt: attempt, operation: operation),
                  !(error is CancellationError) else { return }
            if losesAccess(error) {
                dayState = .denied
                eventState = .denied
            } else {
                eventState = .failed
            }
        }
    }

    private func acceptsDay(_ attempt: UUID, operation: UUID) -> Bool {
        !Task.isCancelled && dayAttempt == attempt && dayOperation == operation
    }

    private func acceptsEvent(_ route: Selection, attempt: UUID, operation: UUID) -> Bool {
        !Task.isCancelled && selection == route && detailAttempt == attempt && detailOperation == operation
    }

    private func losesAccess(_ error: any Error) -> Bool {
        let reason = error as? WorkspaceCalendarSourceError
        return reason == .denied || reason == .staleSession
    }
}
