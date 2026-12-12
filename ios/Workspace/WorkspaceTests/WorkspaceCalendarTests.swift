import Foundation
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceCalendarTests: XCTestCase {
    func testDayIntervalsAndNavigationPreserveLocalDatesAcrossDST() async throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try XCTUnwrap(TimeZone(identifier: "America/New_York"))

        for (month, day, hours) in [(3, 8, 23), (11, 1, 25)] {
            let today = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: month, day: day)))
            let calls = CalendarIntervals()
            let source = WorkspaceCalendarSource(scopeID: scope()) { interval in
                await calls.record(interval)
                return []
            }
            let model = makeModel(source: source, date: today, calendar: calendar)

            await model.loadDay(attempt: model.dayAttempt)
            model.moveDay(by: 1)
            await model.loadDay(attempt: model.dayAttempt)
            XCTAssertEqual(calendar.component(.day, from: model.day), day + 1)
            model.moveDay(by: -1)
            XCTAssertEqual(model.day, today)

            let intervals = await calls.intervals
            let interval = try XCTUnwrap(intervals.first)
            XCTAssertEqual(interval.start, today)
            XCTAssertEqual(interval.duration, Double(hours) * 3_600)
            XCTAssertEqual(intervals.last?.start, interval.end)
        }
    }

    func testFixtureLoadsEventsAndShowsEmptyAdjacentDate() async throws {
        let calendar = Calendar(identifier: .gregorian)
        let model = makeModel(
            source: WorkspaceCalendarFixture.source(for: scope(), date: instant, calendar: calendar),
            calendar: calendar
        )

        await model.loadDay(attempt: model.dayAttempt)
        let event = try XCTUnwrap(events(model).first)
        model.openEvent(event.id)
        let selection = try XCTUnwrap(model.selection)
        await model.loadEvent(selection, attempt: model.detailAttempt)
        guard case let .ready(detail) = model.eventState else { return XCTFail("Expected event detail") }
        XCTAssertEqual(detail.id, event.id)
        XCTAssertEqual(detail.location, "Meeting room")

        model.moveDay(by: 1)
        XCTAssertNil(model.selection)
        await model.loadDay(attempt: model.dayAttempt)
        XCTAssertTrue(events(model).isEmpty)
    }

    func testLateDayResponseCannotReplaceNewDay() async throws {
        let calendar = Calendar(identifier: .gregorian)
        let previousDay = calendar.startOfDay(for: instant)
        let gate = CalendarGate<[WorkspaceCalendarEvent]>()
        let late = event("late")
        let current = event("current")
        let source = WorkspaceCalendarSource(scopeID: scope()) { interval in
            if interval.start == previousDay { return await gate.wait() }
            return [current]
        }
        let model = makeModel(source: source, calendar: calendar)
        let attempt = model.dayAttempt
        let previousLoad = Task { await model.loadDay(attempt: attempt) }
        await gate.waitUntilStarted()

        model.moveDay(by: 1)
        await model.loadDay(attempt: model.dayAttempt)
        await gate.resolve([late])
        await previousLoad.value
        XCTAssertEqual(events(model).map(\.id), [current.id])
    }

    func testLateDetailCannotReplaceReopenedEvent() async throws {
        let gate = CalendarGate<WorkspaceCalendarEvent?>()
        var first = event("first")
        first.loadDetail = { await gate.wait() }
        let second = event("second")
        let rows = [first, second]
        let model = makeModel(source: WorkspaceCalendarSource(scopeID: scope()) { _ in rows })
        await model.loadDay(attempt: model.dayAttempt)

        model.openEvent(first.id)
        let previous = try XCTUnwrap(model.selection)
        let attempt = model.detailAttempt
        let previousLoad = Task { await model.loadEvent(previous, attempt: attempt) }
        await gate.waitUntilStarted()
        model.closeEvent()
        model.openEvent(second.id)
        let current = try XCTUnwrap(model.selection)
        await model.loadEvent(current, attempt: model.detailAttempt)

        await gate.resolve(first)
        await previousLoad.value
        guard case let .ready(detail) = model.eventState else { return XCTFail("Expected reopened detail") }
        XCTAssertEqual(detail.id, second.id)
    }

    func testRejectedGenerationCannotReadDayAndRevokedDetailClearsSnapshot() async throws {
        let mismatched = makeModel(source: WorkspaceCalendarSource(scopeID: scope(generation: 2)) { _ in
            XCTFail("A different source generation must not read calendar data")
            return []
        })
        await mismatched.loadDay(attempt: mismatched.dayAttempt)
        guard case .denied = mismatched.dayState else { return XCTFail("Expected generation mismatch") }

        var stale = event("stale")
        stale.loadDetail = { throw WorkspaceCalendarSourceError.staleSession }
        let rows = [stale]
        let model = makeModel(source: WorkspaceCalendarSource(scopeID: scope()) { _ in rows })
        await model.loadDay(attempt: model.dayAttempt)
        model.openEvent(stale.id)
        let route = try XCTUnwrap(model.selection)
        await model.loadEvent(route, attempt: model.detailAttempt)

        guard case .denied = model.dayState, case .denied = model.eventState else {
            return XCTFail("Revocation must hide the day snapshot and detail")
        }
    }

    func testRetriesTransientDayAndDetailThenShowsMissing() async throws {
        let dayCalls = CalendarAttempts()
        let detailCalls = CalendarAttempts()
        var missing = event("missing")
        missing.loadDetail = {
            if await detailCalls.isFirst() { throw WorkspaceCalendarSourceError.unavailable }
            return nil
        }
        let rows = [missing]
        let model = makeModel(source: WorkspaceCalendarSource(scopeID: scope()) { _ in
            if await dayCalls.isFirst() { throw WorkspaceCalendarSourceError.unavailable }
            return rows
        })

        await model.loadDay(attempt: model.dayAttempt)
        guard case .failed = model.dayState else { return XCTFail("Expected retryable day error") }
        model.retryDay()
        await model.loadDay(attempt: model.dayAttempt)
        model.openEvent(missing.id)
        let route = try XCTUnwrap(model.selection)

        await model.loadEvent(route, attempt: model.detailAttempt)
        guard case .failed = model.eventState else { return XCTFail("Expected retryable detail error") }
        model.retryEvent()
        await model.loadEvent(route, attempt: model.detailAttempt)
        guard case .missing = model.eventState else { return XCTFail("Expected missing event") }
    }

    private let instant = Date(timeIntervalSince1970: 1_798_000_000)

    private func makeModel(
        source: WorkspaceCalendarSource, date: Date? = nil, calendar: Calendar = .init(identifier: .gregorian)
    ) -> WorkspaceCalendarModel {
        WorkspaceCalendarModel(scopeID: scope(), source: source, initialDate: date ?? instant, calendar: calendar)
    }

    private func scope(generation: UInt64 = 1) -> WorkspaceSignedInScope.ID {
        .init(owner: .init(
            accountID: "preview", organizationID: "org", server: "https://example.test",
            projectID: "project", userID: "user"
        ), generation: generation)
    }

    private func event(_ id: String) -> WorkspaceCalendarEvent {
        WorkspaceCalendarEvent(
            calendarID: "calendar", eventID: id, title: id, startsAt: instant,
            endsAt: instant.addingTimeInterval(1_800), description: nil, location: nil
        )
    }

    private func events(_ model: WorkspaceCalendarModel, file: StaticString = #filePath, line: UInt = #line)
        -> [WorkspaceCalendarEvent] {
        guard case let .ready(events) = model.dayState else {
            XCTFail("Expected ready calendar day", file: file, line: line)
            return []
        }
        return events
    }
}

private actor CalendarIntervals {
    private(set) var intervals: [DateInterval] = []

    func record(_ interval: DateInterval) { intervals.append(interval) }
}

private actor CalendarAttempts {
    private var count = 0

    func isFirst() -> Bool {
        count += 1
        return count == 1
    }
}

/// Через поток сообщает тесту, что запрос начался и его можно завершить вручную.
private actor CalendarGate<Value: Sendable> {
    private let entered = AsyncStream<Void>.makeStream()
    private var pending: CheckedContinuation<Value, Never>?

    func wait() async -> Value {
        await withCheckedContinuation { continuation in
            pending = continuation
            entered.continuation.yield(())
            entered.continuation.finish()
        }
    }

    func waitUntilStarted() async {
        for await _ in entered.stream { break }
    }

    func resolve(_ value: Value) {
        pending?.resume(returning: value)
        pending = nil
    }
}
