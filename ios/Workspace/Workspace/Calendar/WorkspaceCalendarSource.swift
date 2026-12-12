import Foundation

/// Чтение событий одного дня в пределах выбранного сеанса.
struct WorkspaceCalendarSource: Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let loadDay: @Sendable (DateInterval) async throws -> [WorkspaceCalendarEvent]
}

/// Данные для повестки дня и карточки события.
struct WorkspaceCalendarEvent: Identifiable, Sendable {
    struct ID: Hashable, Sendable {
        let calendarID: String
        let eventID: String
    }

    let calendarID: String
    let eventID: String
    let title: String
    let startsAt: Date
    let endsAt: Date
    let description: String?
    let location: String?
    var loadDetail: (@Sendable () async throws -> WorkspaceCalendarEvent?)?

    var id: ID { ID(calendarID: calendarID, eventID: eventID) }
}

/// Ошибки, по которым экран определяет доступность повторной попытки.
enum WorkspaceCalendarSourceError: Error, Equatable {
    case denied
    case staleSession
    case unavailable
}

extension WorkspaceCalendarSource {
    /// Привязывает день и карточку к тому же владельцу и поколению, что и оболочка.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        let scopeID = WorkspaceSignedInScope(context: owner, generation: generation, projectName: nil).id
        return Self(scopeID: scopeID) { interval in
            do {
                let rows = try await auth.loadCalendarDay(
                    owner: owner,
                    generation: generation,
                    from: interval.start.ISO8601Format(),
                    to: interval.end.ISO8601Format()
                )
                return try rows.map { row in
                    var item = try parseEvent(
                        calendarID: row.calendarId, eventID: row.id, title: row.title,
                        startsAt: row.startsAt, endsAt: row.endsAt,
                        description: row.description, location: row.location
                    )
                    item.loadDetail = { [reference = row.event] in
                        do {
                            guard let detail = try await auth.loadCalendarEvent(
                                owner: owner, generation: generation, event: reference
                            ) else { return nil }
                            return try parseEvent(
                                calendarID: detail.calendarId, eventID: detail.id, title: detail.title,
                                startsAt: detail.startsAt, endsAt: detail.endsAt,
                                description: detail.description, location: detail.location
                            )
                        } catch {
                            throw mapError(error)
                        }
                    }
                    return item
                }
            } catch {
                throw mapError(error)
            }
        }
    }

    /// Разбирает время ядра, включая дробные секунды, в абсолютную дату Foundation.
    private static func parseEvent(
        calendarID: String, eventID: String, title: String, startsAt: String, endsAt: String,
        description: String?, location: String?
    ) throws -> WorkspaceCalendarEvent {
        guard let start = workspaceMessengerDate(startsAt),
              let end = workspaceMessengerDate(endsAt) else {
            throw WorkspaceCalendarSourceError.unavailable
        }
        return WorkspaceCalendarEvent(
            calendarID: calendarID, eventID: eventID, title: title, startsAt: start, endsAt: end,
            description: description, location: location
        )
    }

    /// Сводит ошибки транспорта к статусам, которые понятны экрану.
    private static func mapError(_ error: any Error) -> any Error {
        if error is CancellationError { return error }
        switch error as? MobileCalendarError {
        case .Denied: return WorkspaceCalendarSourceError.denied
        case .StaleSession: return WorkspaceCalendarSourceError.staleSession
        case .Unavailable, .InvalidRange, nil: return WorkspaceCalendarSourceError.unavailable
        }
    }
}
