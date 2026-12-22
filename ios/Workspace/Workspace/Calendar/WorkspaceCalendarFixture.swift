import Foundation

/// Две условные встречи на одном дне и пустые соседние даты без доступа к сети.
enum WorkspaceCalendarFixture {
    static func source(
        for scopeID: WorkspaceSignedInScope.ID,
        date: Date = .now,
        calendar: Calendar = .autoupdatingCurrent,
        store: WorkspaceCalendarFixtureMeetingStore? = nil
    ) -> WorkspaceCalendarSource {
        let day = calendar.startOfDay(for: date)
        return WorkspaceCalendarSource(scopeID: scopeID) { interval in
            guard interval.start == day else { return [] }
            var events = [
                event("planning", title: "Sprint planning", hour: 10, date: day, calendar: calendar),
                event("check-in", title: "Design check-in", hour: 14, date: day, calendar: calendar)
            ].compactMap { $0 }
            if let store, !events.isEmpty {
                events[0] = await store.decorate(events[0])
            }
            return events
        }
    }

    private static func event(
        _ id: String, title: String, hour: Int, date: Date, calendar: Calendar
    ) -> WorkspaceCalendarEvent? {
        guard let start = calendar.date(bySettingHour: hour, minute: 0, second: 0, of: date),
              let end = calendar.date(byAdding: .minute, value: 45, to: start) else { return nil }
        return WorkspaceCalendarEvent(
            calendarID: "preview", eventID: id, title: title, startsAt: start, endsAt: end,
            description: "Review priorities and leave time for questions.",
            location: "Meeting room"
        )
    }
}


/// Хранит изменения тестовой встречи между открытиями карточки.
actor WorkspaceCalendarFixtureMeetingStore {
    private var title: String?
    private var start: Date?
    private var end: Date?
    private var participants = ["alex"]
    private var canEdit = true

    /// Возвращает карточку организатора с локальным обработчиком сохранения.
    func decorate(_ original: WorkspaceCalendarEvent) -> WorkspaceCalendarEvent {
        var event = WorkspaceCalendarEvent(
            calendarID: original.calendarID, eventID: original.eventID,
            title: title ?? original.title, startsAt: start ?? original.startsAt,
            endsAt: end ?? original.endsAt, description: original.description, location: original.location
        )
        event.participants = participants
        event.canEdit = canEdit
        event.organizer = true
        let currentParticipants = participants
        let currentCanEdit = canEdit
        event.update = { title, start, end in
            await self.save(title: title, start: start, end: end, participants: currentParticipants, canEdit: currentCanEdit)
        }
        event.updateParticipants = { title, start, end, participants, canEdit in
            await self.save(title: title, start: start, end: end, participants: participants, canEdit: canEdit)
        }
        event.loadDetail = { await self.decorate(original) }
        return event
    }

    /// Сохраняет значения формы в памяти для следующего открытия.
    private func save(title: String, start: Date, end: Date, participants: [String], canEdit: Bool) {
        self.title = title
        self.start = start
        self.end = end
        self.participants = participants
        self.canEdit = canEdit
    }
}

#if DEBUG
import SwiftUI

/// Открывает тот же экран дня в штатном стеке вкладок на вымышленных событиях.
struct WorkspaceCalendarFixtureScreen: View {
    private static let scope = WorkspaceSignedInScope(context: OwnerContext(
        accountId: "calendar-fixture-account",
        organizationId: "calendar-fixture-organization",
        server: "https://workspace.example.invalid",
        projectId: "calendar-fixture-project",
        userId: "calendar-fixture-user"
    ), generation: 1, projectName: "Design workshop")

    @State private var date = Date()
    @State private var calendar = Calendar.current
    @State private var retry = WorkspaceCalendarFixtureRetry()
    @State private var meeting = WorkspaceCalendarFixtureMeetingStore()

    var body: some View {
        let scope = Self.scope
        WorkspaceSignedInShell(scope: scope, sections: [.calendar, .profile]) { section in
            if section == .calendar {
                WorkspaceCalendarScreen(scopeID: scope.id, source: source, initialDate: date, calendar: calendar)
            } else {
                WorkspaceOwnProfileScreen(scope: scope, model: WorkspaceProfileModel(source: nil))
            }
        }
    }

    /// Показывает ошибку ровно один раз на следующем дне, после повтора день пуст.
    private var source: WorkspaceCalendarSource {
        let scopeID = Self.scope.id
        let populated = WorkspaceCalendarFixture.source(for: scopeID, date: date, calendar: calendar, store: meeting)
        let nextDay = calendar.dateInterval(of: .day, for: date)?.end
        let retry = self.retry
        var source = WorkspaceCalendarSource(scopeID: scopeID) { interval in
            if interval.start == nextDay {
                try await retry.failFirstAttempt()
            }
            return try await populated.loadDay(interval)
        }
        source.participants = {
            [WorkspaceCalendarParticipant(id: "alex", name: "Alex"),
             WorkspaceCalendarParticipant(id: "sam", name: "Sam")]
        }
        return source
    }
}

/// Запоминает первую неудачную попытку, даже если SwiftUI перерисовал оболочку.
private actor WorkspaceCalendarFixtureRetry {
    private var hasAttempted = false

    func failFirstAttempt() throws {
        guard !hasAttempted else { return }
        hasAttempted = true
        throw WorkspaceCalendarSourceError.unavailable
    }
}
#endif
