package com.exordos.workspace.android.calendar

import java.time.DayOfWeek
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.temporal.TemporalAdjusters

internal data class CalendarPeriod(val firstDay: LocalDate, val endExclusive: LocalDate) {
    val dates: List<LocalDate> get() = generateSequence(firstDay) { it.plusDays(1) }
        .takeWhile { it < endExclusive }.toList()

    fun bounds(zone: ZoneId): Pair<Instant, Instant> =
        firstDay.atStartOfDay(zone).toInstant() to endExclusive.atStartOfDay(zone).toInstant()
}

/** Периоды начинаются с понедельника, как в макетах Android. */
internal fun calendarPeriod(selected: LocalDate, mode: CalendarDisplayMode): CalendarPeriod = when (mode) {
    CalendarDisplayMode.Day -> CalendarPeriod(selected, selected.plusDays(1))
    CalendarDisplayMode.Week -> selected.weekStart().let { CalendarPeriod(it, it.plusWeeks(1)) }
    CalendarDisplayMode.Month -> CalendarPeriod(
        selected.withDayOfMonth(1).weekStart(),
        selected.with(TemporalAdjusters.lastDayOfMonth()).weekStart().plusWeeks(1),
    )
}

internal fun calendarShift(day: LocalDate, mode: CalendarDisplayMode, forward: Boolean): LocalDate {
    val step = if (forward) 1L else -1L
    return when (mode) {
        CalendarDisplayMode.Day -> day.plusDays(step)
        CalendarDisplayMode.Week -> day.plusWeeks(step)
        CalendarDisplayMode.Month -> day.plusMonths(step)
    }
}

/** Встреча, закончившаяся ровно в полночь, относится только к предыдущим суткам. */
internal fun calendarOverlapsDay(start: Instant, end: Instant, day: LocalDate, zone: ZoneId): Boolean {
    val (from, to) = calendarDayBounds(day, zone)
    return start < to && end > from
}

private fun LocalDate.weekStart(): LocalDate = with(TemporalAdjusters.previousOrSame(DayOfWeek.MONDAY))
