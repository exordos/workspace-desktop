package com.exordos.workspace.android.calendar

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceSectionLoading
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.readWorkspaceSection
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import java.time.format.FormatStyle
import java.util.Locale
import kotlinx.coroutines.ensureActive
import uniffi.workspace_android.CalendarDayEntry
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WritableCalendarEntry
import uniffi.workspace_android.WorkspaceProfile

/** Формирует полуоткрытое UTC-окно локальной даты и читает карточки на том же входе. */
@Composable
internal fun ConnectedWorkspaceCalendar(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    editors: WorkspaceEditingSession,
) {
    val zone = ZoneId.systemDefault()
    val locale = LocalConfiguration.current.locales[0]
    var epochDay by rememberSaveable { mutableLongStateOf(LocalDate.now(zone).toEpochDay()) }
    var calendarId by rememberSaveable { mutableStateOf<String?>(null) }
    var eventId by rememberSaveable { mutableStateOf<String?>(null) }
    val writable by produceState<List<WritableCalendarEntry>>(emptyList(), profile, owner, generation) {
        try {
            val result = profile.loadWritableCalendars(owner, generation)
            ensureActive()
            value = result
        } catch (_: SectionWriteException) {
            // Повестка доступна независимо от разрешений на редактирование личных календарей.
        }
    }
    val selectedCalendar = calendarId
    val selectedEvent = eventId
    val day = LocalDate.ofEpochDay(epochDay)
    val draft = editors.calendarDraft
    val result = editors.calendarResult
    LaunchedEffect(result) {
        if (result != null) {
            parseInstant(result.startsAt)?.let { start -> epochDay = start.atZone(zone).toLocalDate().toEpochDay() }
            calendarId = result.calendarId
            eventId = result.id
            editors.consumeCalendarResult(result)
        }
    }

    fun openEditor(expected: CalendarDayEntry?) {
        val route = CalendarEditorRoute(day, expected)
        editors.openCalendar(route, CalendarEditorState(route, zone, writable))
    }

    if (draft != null) {
        ConnectedCalendarEditor(draft, editors)
    } else if (selectedCalendar != null && selectedEvent != null) {
        ConnectedCalendarEvent(
            profile, owner, generation, selectedCalendar, selectedEvent, zone, locale,
            onEdit = if (writable.any { it.id == selectedCalendar }) {
                ::openEditor
            } else null,
            onBack = {
                calendarId = null
                eventId = null
            },
        )
    } else {
        ConnectedCalendarDay(
            profile, owner, generation, day, zone, locale,
            onPrevious = { epochDay-- },
            onNext = { epochDay++ },
            onOpen = {
                calendarId = it.calendarId
                eventId = it.eventId
            },
            onCreate = if (writable.isEmpty()) null else { { openEditor(null) } },
        )
    }
}

@Composable
private fun ConnectedCalendarDay(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    day: LocalDate,
    zone: ZoneId,
    locale: Locale,
    onPrevious: () -> Unit,
    onNext: () -> Unit,
    onOpen: (CalendarEventReference) -> Unit,
    onCreate: (() -> Unit)?,
) {
    var attempt by remember { mutableIntStateOf(0) }
    val request by produceState<SectionRead<List<CalendarDayEntry>>>(SectionRead.Loading, day, zone, attempt) {
        value = SectionRead.Loading
        val (from, to) = calendarDayBounds(day, zone)
        value = readWorkspaceSection { profile.loadCalendarDay(owner, generation, from.toString(), to.toString()) }
    }
    val state = when (val result = request) {
        SectionRead.Loading -> CalendarAgendaState.Loading
        is SectionRead.Failed -> {
            if (result.problem != SectionProblem.Unavailable) {
                WorkspaceSectionProblem(R.string.workspace_section_calendar, result.problem)
                return
            }
            CalendarAgendaState.Failed
        }
        is SectionRead.Data -> CalendarAgendaState.Ready(calendarSlots(result.value, day, zone, locale))
    }
    WorkspaceCalendarAgenda(
        dateLabel = DateTimeFormatter.ofLocalizedDate(FormatStyle.LONG).withLocale(locale).format(day),
        state = state,
        onPrevious = onPrevious,
        onNext = onNext,
        onSelectDate = null,
        onOpenEvent = onOpen,
        onCreate = onCreate,
        onRetry = { attempt++ },
    )
}

@Composable
private fun ConnectedCalendarEvent(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    calendarId: String,
    eventId: String,
    zone: ZoneId,
    locale: Locale,
    onEdit: ((CalendarDayEntry) -> Unit)?,
    onBack: () -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    val request by produceState<SectionRead<CalendarDayEntry?>>(SectionRead.Loading, calendarId, eventId, attempt) {
        value = SectionRead.Loading
        value = readWorkspaceSection { profile.loadCalendarEvent(owner, generation, calendarId, eventId) }
    }
    when (val result = request) {
        SectionRead.Loading -> WorkspaceSectionLoading(onBack)
        is SectionRead.Failed -> WorkspaceSectionProblem(
            R.string.workspace_section_calendar, result.problem, onRetry = { attempt++ }, onBack = onBack,
        )
        is SectionRead.Data -> {
            val event = result.value
            if (event == null) {
                WorkspaceSectionProblem(R.string.workspace_section_calendar, SectionProblem.NotFound, onBack = onBack)
            } else {
                val begin = parseInstant(event.startsAt)
                val end = parseInstant(event.endsAt)
                val whenLabel = if (begin == null || end == null) "" else {
                    val startLabel = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)
                        .withLocale(locale).withZone(zone).format(begin)
                    "$startLabel – ${timeLabel(end, locale, zone)}"
                }
                WorkspaceCalendarEvent(
                    CalendarEventDetails(event.title, whenLabel, null, event.location, event.description),
                    onBack = onBack,
                    onEdit = onEdit?.let { edit -> { edit(event) } },
                )
            }
        }
    }
}

internal fun calendarDayBounds(day: LocalDate, zone: ZoneId): Pair<Instant, Instant> =
    day.atStartOfDay(zone).toInstant() to day.plusDays(1).atStartOfDay(zone).toInstant()

private fun calendarSlots(
    events: List<CalendarDayEntry>,
    day: LocalDate,
    zone: ZoneId,
    locale: Locale,
): List<CalendarAgendaSlot> {
    val byHour = events.mapNotNull { event ->
        val starts = parseInstant(event.startsAt) ?: return@mapNotNull null
        val ends = parseInstant(event.endsAt) ?: return@mapNotNull null
        val localStart = starts.atZone(zone)
        val firstHour = if (localStart.toLocalDate().isBefore(day)) 0 else localStart.hour
        firstHour to CalendarEventRow(
            reference = CalendarEventReference(event.calendarId, event.id),
            title = event.title,
            timeLabel = "${timeLabel(starts, locale, zone)} – ${timeLabel(ends, locale, zone)}",
        )
    }.groupBy({ it.first }, { it.second })
    val first = minOf(8, byHour.keys.minOrNull() ?: 8)
    val last = maxOf(17, byHour.keys.maxOrNull() ?: 17)
    return (first..last).map { hour ->
        val time = day.atTime(hour, 0).atZone(zone).toInstant()
        CalendarAgendaSlot(hour.toString(), timeLabel(time, locale, zone), byHour[hour].orEmpty())
    }
}

private fun parseInstant(value: String): Instant? = try {
    Instant.parse(value)
} catch (_: DateTimeParseException) {
    null
}

private fun timeLabel(instant: Instant, locale: Locale, zone: ZoneId): String =
    DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale).withZone(zone).format(instant)
