package com.exordos.workspace.android.calendar

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.format.DateTimeParseException
import java.util.UUID
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.CalendarDayEntry
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WritableCalendarEntry

internal data class CalendarEditorRoute(val day: LocalDate, val expected: CalendarDayEntry?)

internal data class CalendarWriteRequest(
    val eventId: String,
    val calendarId: String,
    val expected: CalendarDayEntry?,
    val title: String,
    val starts: Instant,
    val ends: Instant,
    val retry: Boolean,
)

/** Удерживает редакцию и исходный UUID в памяти рабочего показа. */
internal class CalendarEditorState(
    val route: CalendarEditorRoute,
    private val zone: ZoneId,
    val calendars: List<WritableCalendarEntry>,
    private val write: suspend (WorkspaceEditingSession, CalendarWriteRequest) -> CalendarDayEntry = ::writeCalendarEvent,
) {
    private val expected = route.expected
    private val eventId = expected?.id ?: UUID.randomUUID().toString()
    private val oldStart = expected?.startsAt?.parseCalendarInstant()
    private val oldEnd = expected?.endsAt?.parseCalendarInstant()
    private val from = oldStart?.atZone(zone)?.toLocalDateTime() ?: route.day.atTime(9, 0)
    private val to = oldEnd?.atZone(zone)?.toLocalDateTime() ?: from.plusHours(1)
    private val initial = CalendarEditorFields(expected?.title.orEmpty(), expected?.calendarId ?: calendars.firstOrNull()?.id, from, to)
    var fields by mutableStateOf(initial)
    var error by mutableStateOf<Int?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    var retryCreate by mutableStateOf(false)
        private set
    var mustReopen by mutableStateOf(false)
        private set
    private var command: Job? = null
    val interval get() = calendarWriteInterval(fields.starts, fields.ends, zone, oldStart, oldEnd)
    val unsaved get() = fields != initial
    val uncertain get() = retryCreate || error == R.string.workspace_write_unknown
    val zoneId get() = zone.id

    fun submit(editors: WorkspaceEditingSession) {
        if (busy || mustReopen) return
        val selected = fields
        val calendar = selected.calendarId ?: return
        val (starts, ends) = interval ?: return
        busy = true
        error = null
        command = editors.scope.launch {
            try {
                val saved = write(
                    editors,
                    CalendarWriteRequest(eventId, calendar, expected, selected.title, starts, ends, retryCreate),
                )
                ensureActive()
                editors.completeCalendar(this@CalendarEditorState, saved)
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (issue is SectionWriteException.UnknownOutcome && expected == null) retryCreate = true
                if (issue is SectionWriteException.Conflict ||
                    (issue is SectionWriteException.UnknownOutcome && expected != null)
                ) mustReopen = true
                error = issue.messageResource()
            } finally {
                busy = false
            }
        }
    }

    fun close() {
        command?.cancel()
    }
}

private suspend fun writeCalendarEvent(
    editors: WorkspaceEditingSession,
    request: CalendarWriteRequest,
): CalendarDayEntry {
    val previous = request.expected
    return if (previous == null) {
        editors.profile.createCalendarEvent(
            editors.owner, editors.generation, request.eventId, request.calendarId,
            request.title, request.starts.toString(), request.ends.toString(), request.retry,
        )
    } else {
        editors.profile.updateCalendarEvent(
            editors.owner, editors.generation, previous, request.title, request.starts.toString(), request.ends.toString(),
        )
    }
}

@Composable
internal fun ConnectedCalendarEditor(model: CalendarEditorState, editors: WorkspaceEditingSession) {
    val intervalValid = model.interval != null
    WorkspaceCalendarEditor(
        value = model.fields,
        calendars = model.calendars.map { CalendarEditorOption(it.id, it.title) },
        editing = model.route.expected != null,
        busy = model.busy,
        problem = model.error?.let { stringResource(it) }
            ?: if (!intervalValid) stringResource(R.string.calendar_editor_invalid_time) else null,
        retry = model.retryCreate,
        onValueChange = { model.fields = it },
        onSave = { model.submit(editors) },
        onBack = editors::closeCalendar,
        requiresReload = model.mustReopen,
        intervalValid = intervalValid,
        confirmLeave = model.unsaved,
        uncertainExit = model.uncertain,
        timeZone = model.zoneId,
    )
}

/** Не сдвигает несуществующее время и сохраняет исходный offset неизменённого поля. */
internal fun calendarWriteInterval(
    starts: LocalDateTime,
    ends: LocalDateTime,
    zone: ZoneId,
    preservedStart: Instant? = null,
    preservedEnd: Instant? = null,
): Pair<Instant, Instant>? {
    val from = calendarWriteInstant(starts, zone, preservedStart) ?: return null
    val end = calendarWriteInstant(ends, zone, preservedEnd) ?: return null
    return if (end.isAfter(from)) from to end else null
}

private fun calendarWriteInstant(local: LocalDateTime, zone: ZoneId, preserved: Instant?): Instant? {
    if (preserved?.atZone(zone)?.toLocalDateTime() == local) return preserved
    return zone.rules.getValidOffsets(local).firstOrNull()?.let { local.toInstant(it) }
}

private fun String.parseCalendarInstant(): Instant? = try {
    Instant.parse(this)
} catch (_: DateTimeParseException) {
    null
}
