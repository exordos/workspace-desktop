import Foundation

/// Чтение событий одного дня в пределах выбранного сеанса.
struct WorkspaceCalendarSource: Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let loadDay: @Sendable (DateInterval) async throws -> [WorkspaceCalendarEvent]
    var writable: (@Sendable () async throws -> [MobileWritableCalendar])?
    var participants: (@Sendable () async throws -> [WorkspaceCalendarParticipant])?
    var create: (@Sendable (String, String, String, Date, Date, Bool, [String], Bool) async throws -> Void)?

    init(scopeID: WorkspaceSignedInScope.ID, loadDay: @escaping @Sendable (DateInterval) async throws -> [WorkspaceCalendarEvent]) {
        self.scopeID = scopeID
        self.loadDay = loadDay
    }
}

/// Участник, доступный для приглашения в текущем проекте.
struct WorkspaceCalendarParticipant: Identifiable, Sendable {
    let id: String
    let name: String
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
    var participants: [String] = []
    var canEdit = false
    var organizer = false
    var updateParticipants: (@Sendable (String, Date, Date, [String], Bool) async throws -> Void)?
    var update: (@Sendable (String, Date, Date) async throws -> Void)?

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
        var source = Self(scopeID: scopeID, loadDay: { interval in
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
                    item.loadDetail = { [reference = row.event, writable = row.writable] in
                        do {
                            guard let detail = try await auth.loadCalendarEvent(
                                owner: owner, generation: generation, event: reference
                            ) else { return nil }
                            var result = try parseEvent(
                                calendarID: detail.calendarId, eventID: detail.id, title: detail.title,
                                startsAt: detail.startsAt, endsAt: detail.endsAt,
                                description: detail.description, location: detail.location
                            )
                            result.participants = detail.participants
                            result.canEdit = detail.canEdit
                            result.organizer = detail.organizer
                            let originalStart = result.startsAt
                            let originalEnd = result.endsAt
                            if writable && detail.organizer {
                                result.updateParticipants = { title, start, end, participants, canEdit in
                                    _ = try await auth.updateCalendarParticipants(
                                        owner: owner, generation: generation, event: reference, expected: detail, title: title,
                                        start: start == originalStart ? detail.startsAt : start.ISO8601Format(),
                                        end: end == originalEnd ? detail.endsAt : end.ISO8601Format(),
                                        participants: participants, canEdit: canEdit
                                    )
                                }
                            }
                            if writable {
                                result.update = { title, start, end in
                                    _ = try await auth.updateCalendarEvent(
                                        owner: owner, generation: generation, event: reference, expected: detail, title: title,
                                        start: start == originalStart ? detail.startsAt : start.ISO8601Format(),
                                        end: end == originalEnd ? detail.endsAt : end.ISO8601Format()
                                    )
                                }
                            }
                            return result
                        } catch {
                            throw mapError(error)
                        }
                    }
                    return item
                }
            } catch {
                throw mapError(error)
            }
        })
        source.writable = { try await auth.writableCalendars(owner: owner, generation: generation) }
        source.participants = {
            let peers = (try? await auth.loadDirectChatPeers(owner: owner, generation: generation)) ?? []
            let ids = try await auth.calendarParticipants(owner: owner, generation: generation)
            let names = Dictionary(peers.map { ($0.id.lowercased(), $0.displayName) }, uniquingKeysWith: { first, _ in first })
            return ids.map { WorkspaceCalendarParticipant(id: $0, name: names[$0.lowercased()] ?? $0) }
                .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        }
        source.create = { id, calendar, title, start, end, retry, participants, canEdit in
            _ = try await auth.createCalendarEvent(
                owner: owner, generation: generation, id: id, calendarId: calendar, title: title,
                start: start.ISO8601Format(), end: end.ISO8601Format(), retry: retry,
                participants: participants, canEdit: canEdit
            )
        }
        return source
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
        default: return WorkspaceCalendarSourceError.unavailable
        }
    }
}
