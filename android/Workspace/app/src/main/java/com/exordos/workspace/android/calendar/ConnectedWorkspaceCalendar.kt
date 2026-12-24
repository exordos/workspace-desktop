package com.exordos.workspace.android.calendar

import android.app.DatePickerDialog
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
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
import uniffi.workspace_android.CalendarParticipantEntry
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
    var mode by rememberSaveable { mutableStateOf(CalendarDisplayMode.Day) }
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
    var participantAttempt by remember { mutableIntStateOf(0) }
    val participants by key(profile, owner, generation, participantAttempt) {
        produceState<SectionRead<List<CalendarParticipantEntry>>>(SectionRead.Loading) {
            value = readWorkspaceSection { profile.loadCalendarParticipants(owner, generation) }
        }
    }
    val names = (participants as? SectionRead.Data)?.value.orEmpty().associate { it.id to it.name }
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
        editors.openCalendar(route, CalendarEditorState(route, zone, writable, currentUser = owner.userId))
    }

    if (draft != null) {
        ConnectedCalendarEditor(draft, editors, participants, onRetryParticipants = { participantAttempt++ })
    } else if (selectedCalendar != null && selectedEvent != null) {
        ConnectedCalendarEvent(
            profile, owner, generation, selectedCalendar, selectedEvent, zone, locale, names,
            calendarName = writable.firstOrNull { it.id == selectedCalendar }?.title,
            onEdit = (::openEditor).takeIf { writable.any { it.id == selectedCalendar } },
            onBack = {
                calendarId = null
                eventId = null
            },
        )
    } else {
        ConnectedCalendarAgenda(
            profile, owner, generation, day, zone, locale, mode,
            onModeSelected = { mode = it },
            onDate = { epochDay = it.toEpochDay() },
            onOpen = {
                calendarId = it.calendarId
                eventId = it.eventId
            },
            onCreate = if (writable.isEmpty()) null else { { openEditor(null) } },
        )
    }
}

@Composable
private fun ConnectedCalendarAgenda(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    day: LocalDate,
    zone: ZoneId,
    locale: Locale,
    mode: CalendarDisplayMode,
    onModeSelected: (CalendarDisplayMode) -> Unit,
    onDate: (LocalDate) -> Unit,
    onOpen: (CalendarEventReference) -> Unit,
    onCreate: (() -> Unit)?,
) {
    var attempt by remember { mutableIntStateOf(0) }
    val period = calendarPeriod(day, mode)
    val request by key(profile, owner, generation, period, zone, attempt) {
        produceState<SectionRead<List<CalendarDayEntry>>>(SectionRead.Loading) {
            val (from, to) = period.bounds(zone)
            value = readWorkspaceSection { profile.loadCalendarDay(owner, generation, from.toString(), to.toString()) }
        }
    }
    val dates = if (mode == CalendarDisplayMode.Day) emptyList() else period.dates.map { date ->
        CalendarPeriodDay(date, date == day, mode != CalendarDisplayMode.Month || date.month == day.month)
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
        is SectionRead.Data -> if (mode == CalendarDisplayMode.Day) {
            CalendarAgendaState.Ready(calendarSlots(result.value, day, zone, locale))
        } else CalendarAgendaState.PeriodReady(dates.map { date ->
            date.copy(events = calendarRows(result.value, date.date, zone, locale).map { it.second })
        })
    }
    val context = LocalContext.current
    var picker by remember { mutableStateOf<DatePickerDialog?>(null) }
    DisposableEffect(Unit) { onDispose { picker?.dismiss() } }
    WorkspaceCalendarAgenda(
        dateLabel = calendarHeaderDate(day, mode, locale),
        state = state,
        onPrevious = { onDate(calendarShift(day, mode, forward = false)) },
        onNext = { onDate(calendarShift(day, mode, forward = true)) },
        onSelectDate = {
            picker?.dismiss()
            val dialog = DatePickerDialog(context,
                { _, year, month, selectedDay -> onDate(LocalDate.of(year, month + 1, selectedDay)) },
                day.year, day.monthValue - 1, day.dayOfMonth)
            picker = dialog
            dialog.setOnDismissListener { if (picker === dialog) picker = null }
            dialog.show()
        },
        onOpenEvent = onOpen,
        onCreate = onCreate,
        onRetry = { attempt++ },
        mode = mode,
        availableModes = CalendarDisplayMode.entries.toSet(),
        onModeSelected = onModeSelected,
        periodDays = dates,
        onDaySelected = onDate,
    )
}

/** Форматирует дату периода на языке экрана, вне зависимости от её хранения. */
internal fun calendarHeaderDate(day: LocalDate, mode: CalendarDisplayMode, locale: Locale): String {
    val formatter = if (mode == CalendarDisplayMode.Month) DateTimeFormatter.ofPattern("LLLL yyyy", locale)
        else DateTimeFormatter.ofLocalizedDate(FormatStyle.LONG).withLocale(locale)
    return formatter.format(day)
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
    names: Map<String, String>,
    calendarName: String?,
    onEdit: ((CalendarDayEntry) -> Unit)?,
    onBack: () -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    val request by key(profile, owner, generation, calendarId, eventId, attempt) {
        produceState<SectionRead<CalendarDayEntry?>>(SectionRead.Loading) {
            value = readWorkspaceSection { profile.loadCalendarEvent(owner, generation, calendarId, eventId) }
        }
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
                val whenLabel = if (begin == null || end == null) "" else eventInterval(begin, end, zone, locale, true)
                val organizer = event.organizerId?.let { id ->
                    if (id.equals(owner.userId, ignoreCase = true)) stringResource(R.string.calendar_you) else names[id] ?: id
                }
                WorkspaceCalendarEvent(
                    CalendarEventDetails(event.title, whenLabel, calendarName, event.location, event.description,
                        organizer, event.participantIds.orEmpty().map { names[it] ?: it }),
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
    val byHour = calendarRows(events, day, zone, locale).groupBy({ it.first }, { it.second })
    val first = minOf(8, byHour.keys.minOrNull() ?: 8)
    val last = maxOf(17, byHour.keys.maxOrNull() ?: 17)
    return (first..last).map { hour ->
        val time = day.atTime(hour, 0).atZone(zone).toInstant()
        CalendarAgendaSlot(hour.toString(), timeLabel(time, locale, zone), byHour[hour].orEmpty())
    }
}

private val eventColors = listOf(Color(0xFF649DEF), Color(0xFF9E87DE), Color(0xFFD66AAE), Color(0xFFF58749))

private fun calendarRows(events: List<CalendarDayEntry>, day: LocalDate, zone: ZoneId, locale: Locale) =
    events.mapNotNull { event ->
        val starts = parseInstant(event.startsAt) ?: return@mapNotNull null
        val ends = parseInstant(event.endsAt) ?: return@mapNotNull null
        if (!calendarOverlapsDay(starts, ends, day, zone)) return@mapNotNull null
        val localStart = starts.atZone(zone)
        val firstHour = if (localStart.toLocalDate().isBefore(day)) 0 else localStart.hour
        firstHour to CalendarEventRow(
            reference = CalendarEventReference(event.calendarId, event.id),
            title = event.title,
            timeLabel = eventInterval(starts, ends, zone, locale),
            color = eventColors[Math.floorMod(event.calendarId.hashCode(), eventColors.size)],
        )
    }

private fun eventInterval(start: Instant, end: Instant, zone: ZoneId, locale: Locale, withDate: Boolean = false): String {
    val spansDays = start.atZone(zone).toLocalDate() != end.atZone(zone).toLocalDate()
    val dateTime = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)
        .withLocale(locale).withZone(zone)
    val left = if (withDate || spansDays) dateTime.format(start) else timeLabel(start, locale, zone)
    val right = if (spansDays) dateTime.format(end) else timeLabel(end, locale, zone)
    return "$left – $right"
}

private fun parseInstant(value: String): Instant? = try {
    Instant.parse(value)
} catch (_: DateTimeParseException) {
    null
}

private fun timeLabel(instant: Instant, locale: Locale, zone: ZoneId): String =
    DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale).withZone(zone).format(instant)
