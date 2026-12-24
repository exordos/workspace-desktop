package com.exordos.workspace.android.calendar

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.SectionRead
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
import uniffi.workspace_android.CalendarParticipantChange
import uniffi.workspace_android.CalendarParticipantEntry
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WritableCalendarEntry
import uniffi.workspace_android.calendarCanReplaceParticipants

internal data class CalendarEditorRoute(val day: LocalDate, val expected: CalendarDayEntry?)

internal data class CalendarWriteRequest(
    val eventId: String,
    val calendarId: String,
    val expected: CalendarDayEntry?,
    val title: String,
    val starts: Instant,
    val ends: Instant,
    val retry: Boolean,
    val participants: CalendarParticipantChange?,
)

/** Удерживает редакцию и исходный UUID в памяти рабочего показа. */
internal class CalendarEditorState(
    val route: CalendarEditorRoute,
    private val zone: ZoneId,
    val calendars: List<WritableCalendarEntry>,
    currentUser: String = "",
    private val write: suspend (WorkspaceEditingSession, CalendarWriteRequest) -> CalendarDayEntry = ::writeCalendarEvent,
) {
    private val expected = route.expected
    private val eventId = expected?.id ?: UUID.randomUUID().toString()
    private val oldStart = expected?.startsAt?.parseCalendarInstant()
    private val oldEnd = expected?.endsAt?.parseCalendarInstant()
    private val from = oldStart?.atZone(zone)?.toLocalDateTime() ?: route.day.atTime(9, 0)
    private val to = oldEnd?.atZone(zone)?.toLocalDateTime() ?: from.plusHours(1)
    val mayChangeParticipants = expected == null || calendarCanReplaceParticipants(expected, currentUser)
    private val initial = CalendarEditorFields(expected?.title.orEmpty(), expected?.calendarId ?: calendars.firstOrNull()?.id,
        from, to, expected?.participantIds.orEmpty().toSet(), expected?.participantsCanEdit ?: false)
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

    fun submit(editors: WorkspaceEditingSession, allowedParticipants: Set<String>? = null) {
        if (busy || mustReopen) return
        val selected = fields
        val calendar = selected.calendarId ?: return
        val (starts, ends) = interval ?: return
        if (!canSubmitParticipants(allowedParticipants)) return
        val participantChange = if (participantFieldsChanged()) {
            CalendarParticipantChange(selected.participants.sorted(), selected.participantsCanEdit)
        } else null
        busy = true
        error = null
        command = editors.scope.launch {
            try {
                val saved = write(
                    editors,
                    CalendarWriteRequest(eventId, calendar, expected, selected.title, starts, ends, retryCreate, participantChange),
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

    fun canSubmitParticipants(allowedParticipants: Set<String>?): Boolean = !participantFieldsChanged() ||
        (mayChangeParticipants && allowedParticipants != null && allowedParticipants.containsAll(fields.participants) &&
            (expected != null || fields.participants.isNotEmpty()))

    private fun participantFieldsChanged() = fields.participants != initial.participants ||
        fields.participantsCanEdit != initial.participantsCanEdit
}

private suspend fun writeCalendarEvent(
    editors: WorkspaceEditingSession,
    request: CalendarWriteRequest,
): CalendarDayEntry {
    val previous = request.expected
    return if (previous == null) {
        editors.profile.createCalendarEvent(
            editors.owner, editors.generation, request.eventId, request.calendarId,
            request.title, request.starts.toString(), request.ends.toString(), request.retry, request.participants,
        )
    } else {
        editors.profile.updateCalendarEvent(
            editors.owner, editors.generation, previous, request.title, request.starts.toString(), request.ends.toString(),
            request.participants,
        )
    }
}

@Composable
internal fun ConnectedCalendarEditor(
    model: CalendarEditorState,
    editors: WorkspaceEditingSession,
    participants: SectionRead<List<CalendarParticipantEntry>>,
    onRetryParticipants: () -> Unit,
) {
    val intervalValid = model.interval != null
    val options = (participants as? SectionRead.Data)?.value
        ?.map { CalendarEditorOption(it.id, it.name) }
    val allowed = options?.mapTo(mutableSetOf()) { it.id }
    val participantSelectionValid = model.canSubmitParticipants(allowed)
    WorkspaceCalendarEditor(
        value = model.fields,
        calendars = model.calendars.map { CalendarEditorOption(it.id, it.title) },
        editing = model.route.expected != null,
        busy = model.busy,
        problem = model.error?.let { stringResource(it) }
            ?: if (!intervalValid) stringResource(R.string.calendar_editor_invalid_time) else null,
        retry = model.retryCreate,
        onValueChange = { model.fields = it },
        onSave = { model.submit(editors, allowed) },
        onBack = editors::closeCalendar,
        requiresReload = model.mustReopen,
        intervalValid = intervalValid,
        confirmLeave = model.unsaved,
        uncertainExit = model.uncertain,
        timeZone = model.zoneId,
        participantOptions = options.orEmpty(),
        showParticipants = model.mayChangeParticipants || model.fields.participants.isNotEmpty(),
        participantPickerEnabled = model.mayChangeParticipants && options != null,
        participantSelectionValid = participantSelectionValid,
        participantStatus = when {
            !model.mayChangeParticipants -> null
            participants is SectionRead.Loading -> stringResource(R.string.calendar_participants_loading)
            participants is SectionRead.Failed -> stringResource(R.string.calendar_participants_failed)
            !participantSelectionValid -> stringResource(R.string.calendar_participants_invalid)
            else -> null
        },
        onRetryParticipants = onRetryParticipants.takeIf { participants is SectionRead.Failed && model.mayChangeParticipants },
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
    val offsets = zone.rules.getValidOffsets(local)
    val previousOffset = preserved?.atZone(zone)?.offset
    return (offsets.firstOrNull { it == previousOffset } ?: offsets.firstOrNull())?.let { local.toInstant(it) }
}

private fun String.parseCalendarInstant(): Instant? = try {
    Instant.parse(this)
} catch (_: DateTimeParseException) {
    null
}
