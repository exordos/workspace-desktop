package com.exordos.workspace.android.calendar

import android.app.DatePickerDialog
import android.app.Dialog
import android.app.TimePickerDialog
import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.FilterChip
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLeaveEditorDialog
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceText
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

data class CalendarEditorOption(val id: String, val title: String)

data class CalendarEditorFields(
    val title: String,
    val calendarId: String?,
    val starts: LocalDateTime,
    val ends: LocalDateTime,
    val participants: Set<String> = emptySet(),
    val participantsCanEdit: Boolean = false,
)

/** Собирает локальные дату и время. Владелец передаёт поля операции с устойчивым UUID встречи. */
@Composable
fun WorkspaceCalendarEditor(
    value: CalendarEditorFields,
    calendars: List<CalendarEditorOption>,
    editing: Boolean,
    busy: Boolean,
    problem: String?,
    retry: Boolean,
    onValueChange: (CalendarEditorFields) -> Unit,
    onSave: () -> Unit,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    requiresReload: Boolean = false,
    intervalValid: Boolean = value.ends > value.starts,
    confirmLeave: Boolean = false,
    uncertainExit: Boolean = false,
    timeZone: String? = null,
    participantOptions: List<CalendarEditorOption> = emptyList(),
    showParticipants: Boolean = false,
    participantPickerEnabled: Boolean = false,
    participantSelectionValid: Boolean = true,
    participantStatus: String? = null,
    onRetryParticipants: (() -> Unit)? = null,
) {
    var leaving by remember { mutableStateOf(false) }
    fun requestBack() {
        if (busy) return
        if (confirmLeave || uncertainExit) leaving = true else onBack()
    }
    BackHandler(onBack = ::requestBack)
    Column(modifier.fillMaxSize().testTag("workspaceCalendarEditor")) {
        WorkspaceSectionHeader(
            stringResource(if (editing) R.string.calendar_edit_event else R.string.calendar_create_event),
            leading = {
                TextButton(onClick = ::requestBack, enabled = !busy, modifier = Modifier.testTag("calendarEditorBack")) {
                    Text(stringResource(R.string.calendar_back))
                }
            },
        )
        Column(
            Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value.title, { onValueChange(value.copy(title = it)) },
                modifier = Modifier.fillMaxWidth().testTag("calendarEditorTitle"),
                enabled = !busy && !retry && !requiresReload,
                label = { Text(stringResource(R.string.calendar_editor_title)) },
                singleLine = true,
            )
            if (showParticipants) CalendarEditorParticipants(
                value, participantOptions, participantPickerEnabled && !busy && !retry && !requiresReload,
                participantStatus, onRetryParticipants?.takeUnless { busy || retry || requiresReload }, onValueChange,
            )
            if (!editing) {
                CalendarEditorSelector(
                    calendars, value.calendarId, enabled = !busy && !retry && !requiresReload,
                    onSelect = { onValueChange(value.copy(calendarId = it)) },
                )
            }
            CalendarEditorTime(value.starts, R.string.calendar_editor_starts, !busy && !retry && !requiresReload, "calendarEditStart") {
                onValueChange(value.copy(starts = it))
            }
            CalendarEditorTime(value.ends, R.string.calendar_editor_ends, !busy && !retry && !requiresReload, "calendarEditEnd") {
                onValueChange(value.copy(ends = it))
            }
            timeZone?.let { Text(stringResource(R.string.calendar_editor_time_zone, it), color = WorkspaceSecondary) }
            problem?.let { Text(it, color = WorkspaceError) }
        }
        Button(
            onClick = onSave,
            enabled = !busy && !requiresReload && value.title.isNotBlank() && intervalValid && participantSelectionValid &&
                (editing || value.calendarId != null),
            modifier = Modifier.fillMaxWidth().padding(12.dp).testTag("calendarEditorSave"),
        ) {
            val label = when {
                busy -> R.string.calendar_editor_saving
                retry -> R.string.calendar_retry
                else -> R.string.calendar_editor_save
            }
            Text(stringResource(label))
        }
    }
    if (leaving) {
        WorkspaceLeaveEditorDialog(
            uncertain = uncertainExit,
            onContinueEditing = { leaving = false },
            onLeave = {
                leaving = false
                onBack()
            },
        )
    }
}

/** Изменяет состав только выбором из справочника, сохраняя известные UUID исходной встречи. */
@Composable
private fun CalendarEditorParticipants(
    value: CalendarEditorFields,
    options: List<CalendarEditorOption>,
    enabled: Boolean,
    status: String?,
    onRetry: (() -> Unit)?,
    onValueChange: (CalendarEditorFields) -> Unit,
) {
    var query by remember { mutableStateOf("") }
    val names = options.associate { it.id to it.title }
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(stringResource(R.string.calendar_participants), color = WorkspaceSecondary)
        if (enabled) {
            OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth().testTag("calendarParticipantQuery"),
                label = { Text(stringResource(R.string.calendar_participants_search)) }, singleLine = true)
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            for (id in value.participants) {
                FilterChip(selected = true, enabled = enabled, onClick = {
                    val remaining = value.participants - id
                    onValueChange(value.copy(participants = remaining,
                        participantsCanEdit = remaining.isNotEmpty() && value.participantsCanEdit))
                }, label = { Text(names[id] ?: id) }, modifier = Modifier.testTag("calendarParticipantSelected-$id"))
            }
        }
        if (enabled && query.isNotBlank()) {
            val candidates = options.filter {
                it.id !in value.participants && (it.title.contains(query.trim(), ignoreCase = true) ||
                    it.id.contains(query.trim(), ignoreCase = true))
            }.sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER) { it.title }).take(8)
            if (candidates.isEmpty()) Text(stringResource(R.string.calendar_participants_no_matches), color = WorkspaceSecondary)
            for (candidate in candidates) {
                TextButton(onClick = {
                    onValueChange(value.copy(participants = value.participants + candidate.id))
                    query = ""
                }, modifier = Modifier.testTag("calendarParticipantChoice-${candidate.id}")) { Text(candidate.title) }
            }
        }
        if (enabled || value.participants.isNotEmpty()) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Checkbox(value.participantsCanEdit, { onValueChange(value.copy(participantsCanEdit = it)) },
                    modifier = Modifier.testTag("calendarParticipantsCanEdit"),
                    enabled = enabled && value.participants.isNotEmpty())
                Text(stringResource(R.string.calendar_participants_allow_edit), color = WorkspaceText)
            }
        }
        status?.let { Text(it, color = WorkspaceSecondary) }
        if (onRetry != null) TextButton(onClick = onRetry) { Text(stringResource(R.string.calendar_retry)) }
    }
}

@Composable
private fun CalendarEditorSelector(
    calendars: List<CalendarEditorOption>,
    selectedId: String?,
    enabled: Boolean,
    onSelect: (String) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        TextButton(
            onClick = { expanded = true },
            enabled = enabled && calendars.isNotEmpty(),
            modifier = Modifier.testTag("calendarEditCalendar"),
        ) {
            Text(calendars.firstOrNull { it.id == selectedId }?.title ?: stringResource(R.string.calendar_editor_calendar))
        }
        DropdownMenu(expanded = expanded && enabled, onDismissRequest = { expanded = false }) {
            for (calendar in calendars) {
                DropdownMenuItem(
                    text = { Text(calendar.title) },
                    onClick = {
                        expanded = false
                        onSelect(calendar.id)
                    },
                )
            }
        }
    }
}

@Composable
private fun CalendarEditorTime(
    value: LocalDateTime,
    label: Int,
    enabled: Boolean,
    tag: String,
    onValue: (LocalDateTime) -> Unit,
) {
    val context = LocalContext.current
    val locale = LocalConfiguration.current.locales[0]
    var picker by remember { mutableStateOf<Dialog?>(null) }
    DisposableEffect(Unit) {
        onDispose { picker?.dismiss() }
    }

    fun showPicker(dialog: Dialog) {
        picker?.dismiss()
        picker = dialog
        dialog.setOnDismissListener { if (picker === dialog) picker = null }
        dialog.show()
    }

    val dateLabel = DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM).withLocale(locale).format(value)
    val timeLabel = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale).format(value)
    Column {
        Text(stringResource(label), color = WorkspaceSecondary)
        TextButton(
            onClick = {
                showPicker(DatePickerDialog(
                    context,
                    { _, year, month, day -> onValue(LocalDateTime.of(LocalDate.of(year, month + 1, day), value.toLocalTime())) },
                    value.year,
                    value.monthValue - 1,
                    value.dayOfMonth,
                ))
            },
            enabled = enabled,
            modifier = Modifier.testTag("${tag}Date"),
        ) { Text(dateLabel) }
        TextButton(
            onClick = {
                showPicker(TimePickerDialog(
                    context,
                    { _, hour, minute -> onValue(LocalDateTime.of(value.toLocalDate(), LocalTime.of(hour, minute))) },
                    value.hour,
                    value.minute,
                    DateFormat.is24HourFormat(context),
                ))
            },
            enabled = enabled,
            modifier = Modifier.testTag("${tag}Time"),
        ) { Text(timeLabel) }
    }
}
