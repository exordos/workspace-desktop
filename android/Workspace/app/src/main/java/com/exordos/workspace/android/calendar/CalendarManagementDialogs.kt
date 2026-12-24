package com.exordos.workspace.android.calendar

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.messageResource
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.CalendarDayEntry
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WritableCalendarEntry

/** Хранит незавершённое создание в рабочем показе, независимо от жизни диалога и Activity. */
internal class CalendarCreationState {
    private enum class Phase { Edit, Verify, Retry }
    private data class Attempt(val id: String, val title: String)

    var name by mutableStateOf("")
        private set
    var busy by mutableStateOf(false)
        private set
    var error by mutableStateOf<Int?>(null)
        private set
    var result by mutableStateOf<WritableCalendarEntry?>(null)
        private set
    private var phase by mutableStateOf(Phase.Edit)
    private var attempt: Attempt? = null

    val editable: Boolean get() = !busy && phase == Phase.Edit
    val canSubmit: Boolean get() {
        val title = name.trim()
        return !busy && title.isNotEmpty() && title.codePointCount(0, title.length) <= 256
    }
    val action: Int get() = when (phase) {
        Phase.Edit -> R.string.calendar_create_button
        Phase.Verify -> R.string.calendar_verify_result
        Phase.Retry -> R.string.calendar_retry_creation
    }

    fun changeName(value: String) {
        if (editable) name = value
    }

    fun dismiss() {
        if (editable) {
            name = ""
            error = null
        }
    }

    fun consumeResult() {
        result = null
    }

    fun submit(
        scope: CoroutineScope,
        create: suspend (id: String, name: String, retry: Boolean) -> WritableCalendarEntry,
        confirm: suspend (id: String, name: String) -> WritableCalendarEntry?,
    ) {
        if (!canSubmit) return
        val previous = phase
        val pending = attempt ?: Attempt(UUID.randomUUID().toString(), name.trim())
        attempt = pending
        phase = Phase.Verify
        busy = true
        error = null
        scope.launch {
            try {
                val response = when (previous) {
                    Phase.Edit -> create(pending.id, pending.title, false)
                    Phase.Verify -> confirm(pending.id, pending.title)
                    Phase.Retry -> create(pending.id, pending.title, true)
                }
                ensureActive()
                if (response == null) {
                    phase = Phase.Retry
                    error = R.string.calendar_creation_unconfirmed
                } else {
                    result = response
                    reset()
                }
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (previous == Phase.Edit && issue !is SectionWriteException.UnknownOutcome) {
                    attempt = null
                    phase = Phase.Edit
                }
                error = issue.messageResource()
            } finally {
                busy = false
            }
        }
    }

    private fun reset() {
        attempt = null
        phase = Phase.Edit
        name = ""
    }
}

/** Редактирует или сверяет текущее создание личного календаря. */
@Composable
internal fun CreateCalendarDialog(
    state: CalendarCreationState,
    onSubmit: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        modifier = Modifier.testTag("calendarCreateDialog"),
        onDismissRequest = { if (!state.busy) onDismiss() },
        title = { Text(stringResource(R.string.calendar_create_calendar)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                OutlinedTextField(
                    value = state.name,
                    onValueChange = state::changeName,
                    modifier = Modifier.fillMaxWidth().testTag("calendarName"),
                    enabled = state.editable,
                    singleLine = true,
                    label = { Text(stringResource(R.string.calendar_name)) },
                )
                CalendarManagementProblem(state.error)
            }
        },
        confirmButton = {
            TextButton(
                enabled = state.canSubmit,
                modifier = Modifier.testTag("calendarCreateConfirm"),
                onClick = onSubmit,
            ) { Text(stringResource(state.action)) }
        },
        dismissButton = { CalendarManagementDismiss(state.busy, onDismiss) },
    )
}

/** Неизменные реквизиты начатого переноса для безопасной сверки после закрытия диалога. */
internal data class CalendarMoveAttempt(
    val event: CalendarDayEntry,
    val source: WritableCalendarEntry,
    val destination: WritableCalendarEntry,
)

/** Хранит незавершённый перенос одного события в рабочем показе. */
internal class CalendarMoveState {
    var pending by mutableStateOf<CalendarMoveAttempt?>(null)
        private set
    var selectedId by mutableStateOf<String?>(null)
        private set
    var result by mutableStateOf<CalendarDayEntry?>(null)
        private set
    var error by mutableStateOf<Int?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    var mustRefresh by mutableStateOf(false)
        private set

    val canChoose: Boolean get() = !busy && pending == null && !mustRefresh
    val action: Int get() = when {
        mustRefresh -> R.string.calendar_reopen_event
        pending != null -> R.string.calendar_verify_result
        else -> R.string.calendar_move_button
    }

    fun select(id: String) {
        if (canChoose) selectedId = id
    }

    fun submit(
        scope: CoroutineScope,
        selection: CalendarMoveAttempt?,
        move: suspend (CalendarMoveAttempt) -> CalendarDayEntry,
        confirm: suspend (CalendarMoveAttempt) -> CalendarDayEntry?,
    ) {
        if (busy || mustRefresh) return
        val previous = pending
        val attempt = previous ?: selection ?: return
        pending = attempt
        busy = true
        error = null
        scope.launch {
            try {
                val response = if (previous == null) move(attempt) else confirm(attempt)
                ensureActive()
                when {
                    response == null -> error = R.string.calendar_move_unconfirmed
                    previous != null && response.calendarId == attempt.source.id -> {
                        pending = null
                        mustRefresh = true
                        error = R.string.calendar_move_stayed_source
                    }
                    else -> {
                        pending = null
                        selectedId = null
                        result = response
                    }
                }
            } catch (issue: SectionWriteException) {
                ensureActive()
                mustRefresh = issue is SectionWriteException.Conflict ||
                    issue is SectionWriteException.NotFound || issue is SectionWriteException.Denied
                if (previous == null && issue !is SectionWriteException.UnknownOutcome) pending = null
                error = issue.messageResource()
            } finally {
                busy = false
            }
        }
    }

    fun refreshed() {
        mustRefresh = false
        if (pending == null) {
            selectedId = null
            error = null
        }
    }

    fun consumeResult() { result = null }
}

/** Показывает доступные назначения и требует явного выбора или сверки прежнего переноса. */
@Composable
internal fun MoveCalendarEventDialog(
    state: CalendarMoveState,
    source: WritableCalendarEntry,
    destinations: List<WritableCalendarEntry>,
    onSubmit: (WritableCalendarEntry?) -> Unit,
    onRefresh: () -> Unit,
    onDismiss: () -> Unit,
) {
    val pending = state.pending
    val selectedId = pending?.destination?.id ?: state.selectedId
    val choices = (destinations + listOfNotNull(pending?.destination)).distinctBy { it.id }
    val selected = choices.firstOrNull { it.id == selectedId }

    AlertDialog(
        modifier = Modifier.testTag("calendarMoveDialog"),
        onDismissRequest = { if (!state.busy) onDismiss() },
        title = { Text(stringResource(R.string.calendar_move_event)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(R.string.calendar_move_source, source.title))
                Column(Modifier.heightIn(max = 280.dp).verticalScroll(rememberScrollState()).selectableGroup()) {
                    for (calendar in choices) {
                        Row(
                            Modifier.fillMaxWidth().heightIn(min = 48.dp)
                                .testTag("calendarMoveTarget-${calendar.id}")
                                .selectable(
                                    selected = calendar.id == selectedId,
                                    enabled = state.canChoose,
                                    role = Role.RadioButton,
                                    onClick = { state.select(calendar.id) },
                                ),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            RadioButton(selected = calendar.id == selectedId, onClick = null)
                            Text(calendar.title)
                        }
                    }
                }
                CalendarManagementProblem(state.error)
            }
        },
        confirmButton = {
            TextButton(
                enabled = (selected != null || state.mustRefresh) && !state.busy,
                modifier = Modifier.testTag("calendarMoveConfirm"),
                onClick = { if (state.mustRefresh) onRefresh() else onSubmit(selected) },
            ) { Text(stringResource(state.action)) }
        },
        dismissButton = { CalendarManagementDismiss(state.busy, onDismiss) },
    )
}

@Composable
private fun CalendarManagementProblem(error: Int?) {
    if (error != null) {
        Text(stringResource(error), Modifier.testTag("calendarManagementProblem"), color = MaterialTheme.colorScheme.error)
    }
}

@Composable
private fun CalendarManagementDismiss(busy: Boolean, onDismiss: () -> Unit) {
    TextButton(onClick = onDismiss, enabled = !busy, modifier = Modifier.testTag("calendarManagementDismiss")) {
        Text(stringResource(R.string.calendar_management_close))
    }
}
