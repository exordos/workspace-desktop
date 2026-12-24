package com.exordos.workspace.android.calendar

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceDivider
import com.exordos.workspace.android.shell.WorkspaceInput
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceSelected
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.WorkspaceToolbarButton

enum class CalendarDisplayMode(@param:StringRes val title: Int) {
    Day(R.string.calendar_mode_day),
    Week(R.string.calendar_mode_week),
    Month(R.string.calendar_mode_month),
}

data class CalendarEventReference(val calendarId: String, val eventId: String)

data class CalendarEventRow(
    val reference: CalendarEventReference,
    val title: String,
    val timeLabel: String,
    val color: Color? = null,
)

data class CalendarAgendaSlot(val id: String, val label: String, val events: List<CalendarEventRow>)

sealed interface CalendarAgendaState {
    data object Loading : CalendarAgendaState
    data object Failed : CalendarAgendaState
    data class Ready(val slots: List<CalendarAgendaSlot>) : CalendarAgendaState
    data class PeriodReady(val days: List<CalendarPeriodDay>) : CalendarAgendaState
}

/** Вид повестки. Выбор даты, часовой пояс и события приходят от владельца календаря. */
@Composable
fun WorkspaceCalendarAgenda(
    dateLabel: String,
    state: CalendarAgendaState,
    onPrevious: () -> Unit,
    onNext: () -> Unit,
    onSelectDate: (() -> Unit)?,
    onOpenEvent: (CalendarEventReference) -> Unit,
    onCreate: (() -> Unit)?,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    mode: CalendarDisplayMode = CalendarDisplayMode.Day,
    availableModes: Set<CalendarDisplayMode> = setOf(CalendarDisplayMode.Day),
    onModeSelected: (CalendarDisplayMode) -> Unit = {},
    periodDays: List<CalendarPeriodDay> = emptyList(),
    onDaySelected: (java.time.LocalDate) -> Unit = {},
    onCreateCalendar: (() -> Unit)? = null,
    createdCalendarName: String? = null,
) {
    Column(modifier.fillMaxSize().testTag("workspaceCalendar")) {
        WorkspaceSectionHeader(
            title = stringResource(R.string.workspace_section_calendar),
            trailing = if (onCreate != null || onCreateCalendar != null) {
                { CalendarCreateAction(onCreate, onCreateCalendar) }
            } else null,
        )
        if (createdCalendarName != null) {
            Text(
                stringResource(R.string.calendar_created, createdCalendarName),
                Modifier.fillMaxWidth().padding(horizontal = 12.dp).testTag("calendarCreated")
                    .semantics { liveRegion = LiveRegionMode.Polite },
                color = WorkspaceText,
                style = WorkspaceBody,
            )
        }
        CalendarModeBar(mode, availableModes, onModeSelected)
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CalendarIcon("‹", stringResource(R.string.calendar_previous), onPrevious, "calendarPrevious")
            Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                if (onSelectDate == null) {
                    Text(dateLabel, Modifier.testTag("calendarDate"), color = WorkspaceText, style = WorkspaceLabel)
                } else {
                    TextButton(onClick = onSelectDate, modifier = Modifier.testTag("calendarDate")) {
                        Text(dateLabel, color = WorkspaceText, style = WorkspaceLabel)
                    }
                }
            }
            CalendarIcon("›", stringResource(R.string.calendar_next), onNext, "calendarNext")
            onSelectDate?.let { select ->
                CalendarIcon("", stringResource(R.string.calendar_select_date), select, "calendarDatePicker")
            }
        }
        val days = (state as? CalendarAgendaState.PeriodReady)?.days ?: periodDays
        if (days.isNotEmpty()) CalendarDateGrid(days, mode, onDaySelected)
        when (state) {
            CalendarAgendaState.Loading -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                CircularProgressIndicator()
            }
            CalendarAgendaState.Failed -> Column(
                Modifier.fillMaxWidth().padding(16.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text(stringResource(R.string.calendar_failed), color = WorkspaceText, style = WorkspaceBody)
                TextButton(onClick = onRetry) { Text(stringResource(R.string.calendar_retry)) }
            }
            is CalendarAgendaState.Ready -> AgendaRows(state.slots, onOpenEvent)
            is CalendarAgendaState.PeriodReady -> CalendarPeriodAgenda(state.days, mode, onOpenEvent)
        }
    }
}

/** Удерживает одно место в шапке для обоих вариантов создания. */
@Composable
private fun CalendarCreateAction(onCreateEvent: (() -> Unit)?, onCreateCalendar: (() -> Unit)?) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        when {
            onCreateEvent != null && onCreateCalendar != null -> {
                CalendarIcon("+", stringResource(R.string.calendar_create_menu), { expanded = true },
                    "calendarCreateOptions", primary = true)
                DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.calendar_create_event)) },
                        onClick = {
                            expanded = false
                            onCreateEvent()
                        },
                        modifier = Modifier.testTag("calendarCreateEvent"),
                    )
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.calendar_create_calendar)) },
                        onClick = {
                            expanded = false
                            onCreateCalendar()
                        },
                        modifier = Modifier.testTag("calendarCreateCalendar"),
                    )
                }
            }
            onCreateEvent != null -> CalendarIcon("+", stringResource(R.string.calendar_create_event), onCreateEvent, primary = true)
            onCreateCalendar != null -> CalendarIcon("+", stringResource(R.string.calendar_create_calendar), onCreateCalendar,
                "calendarCreateCalendar", primary = true)
        }
    }
}

data class CalendarEventDetails(
    val title: String,
    val dateTime: String,
    val calendar: String?,
    val location: String?,
    val description: String?,
    val organizer: String? = null,
    val participants: List<String> = emptyList(),
    val repetition: String? = null,
)

/** Карточка встречи передаёт редактирование владельцу календаря при наличии права. */
@Composable
fun WorkspaceCalendarEvent(
    event: CalendarEventDetails,
    onBack: () -> Unit,
    onEdit: (() -> Unit)?,
    modifier: Modifier = Modifier,
    onDelete: (() -> Unit)? = null,
    onMove: (() -> Unit)? = null,
) {
    BackHandler(onBack = onBack)
    Column(modifier.fillMaxSize().testTag("workspaceCalendarEvent")) {
        WorkspaceSectionHeader(
            title = stringResource(R.string.workspace_section_calendar),
            leading = { CalendarIcon("‹", stringResource(R.string.calendar_back), onBack) },
        )
        LazyColumn(Modifier.weight(1f).fillMaxWidth().padding(horizontal = 12.dp)) {
            item {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(event.title, color = WorkspaceText, style = WorkspaceLabel.copy(fontSize = 20.sp))
                    Text(event.dateTime, color = WorkspaceText, style = WorkspaceLabel.copy(fontSize = 20.sp))
                    HorizontalDivider(color = WorkspaceDivider)
                    event.organizer?.let { EventDetail(R.string.calendar_organizer, it) }
                    if (event.participants.isNotEmpty()) {
                        Text(stringResource(R.string.calendar_participants), color = WorkspaceSecondary, style = WorkspaceCaption)
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            for (name in event.participants) {
                                Text(name, Modifier.clip(RoundedCornerShape(18.dp)).background(WorkspaceInput)
                                    .padding(horizontal = 10.dp, vertical = 6.dp), color = WorkspaceText, style = WorkspaceBody)
                            }
                        }
                    }
                    event.repetition?.let { EventDetail(R.string.calendar_repetition, it) }
                    event.calendar?.let { title ->
                        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                            Box(Modifier.weight(1f)) { EventDetail(R.string.workspace_section_calendar, title) }
                            if (onMove != null) {
                                TextButton(onClick = onMove, modifier = Modifier.testTag("calendarMove")) {
                                    Text(stringResource(R.string.calendar_move_button))
                                }
                            }
                        }
                    }
                    event.location?.let { EventDetail(R.string.calendar_location, it) }
                    event.description?.let { EventDetail(R.string.calendar_description, it) }
                }
            }
        }
        if (onEdit != null || onDelete != null) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (onEdit != null) {
                    Button(onClick = onEdit, modifier = Modifier.weight(1f).testTag("calendarEdit")) {
                        Text(stringResource(R.string.calendar_edit_event))
                    }
                }
                if (onDelete != null) {
                    TextButton(onClick = onDelete, modifier = Modifier.weight(1f).testTag("calendarDelete")) {
                        Text(stringResource(R.string.calendar_delete_event))
                    }
                }
            }
        }
    }
}

@Composable
private fun EventDetail(@StringRes label: Int, content: String) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(stringResource(label), color = WorkspaceSecondary, style = WorkspaceCaption)
        Text(content, color = WorkspaceText, style = WorkspaceBody)
    }
}

@Composable
private fun CalendarModeBar(
    mode: CalendarDisplayMode,
    available: Set<CalendarDisplayMode>,
    onSelect: (CalendarDisplayMode) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp).selectableGroup(),
    ) {
        for (option in CalendarDisplayMode.entries) {
            val selected = option == mode
            Box(
                Modifier.weight(1f).heightIn(min = 48.dp)
                    .testTag("calendarMode-${option.name}")
                    .selectable(selected, enabled = option in available, role = Role.Tab, onClick = { onSelect(option) }),
                contentAlignment = Alignment.Center,
            ) {
                val shape = when (option) {
                    CalendarDisplayMode.Day -> RoundedCornerShape(topStart = 8.dp, bottomStart = 8.dp)
                    CalendarDisplayMode.Week -> RoundedCornerShape(0.dp)
                    CalendarDisplayMode.Month -> RoundedCornerShape(topEnd = 8.dp, bottomEnd = 8.dp)
                }
                Box(
                    Modifier.fillMaxWidth().heightIn(min = 36.dp)
                        .background(if (selected) WorkspaceSelected else WorkspaceSurface, shape)
                        .padding(horizontal = 4.dp, vertical = 4.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        stringResource(option.title),
                        color = if (selected) WorkspaceText else WorkspaceSecondary,
                        style = WorkspaceCaption,
                    )
                }
            }
        }
    }
}

@Composable
private fun AgendaRows(slots: List<CalendarAgendaSlot>, onOpenEvent: (CalendarEventReference) -> Unit) {
    val count = slots.sumOf { it.events.size }
    LazyColumn(Modifier.fillMaxWidth().padding(horizontal = 12.dp)) {
        item {
            Text(
                if (count == 0) stringResource(R.string.calendar_empty)
                else pluralStringResource(R.plurals.calendar_event_count, count, count),
                modifier = Modifier.padding(vertical = 8.dp),
                color = WorkspaceText,
                style = WorkspaceBody,
            )
        }
        items(slots, key = { it.id }) { slot ->
            Row(
                Modifier.fillMaxWidth().heightIn(min = 56.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(slot.label, Modifier.widthIn(min = 44.dp), color = WorkspaceSecondary, style = WorkspaceCaption)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    HorizontalDivider(color = WorkspaceDivider)
                    for (event in slot.events) {
                        EventCard(event, onOpen = { onOpenEvent(event.reference) })
                    }
                }
            }
        }
    }
}

@Composable
internal fun EventCard(event: CalendarEventRow, onOpen: () -> Unit) {
    val color = event.color ?: WorkspaceAccent
    Column(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).clip(RoundedCornerShape(8.dp))
            .background(color.copy(alpha = 0.21f))
            .testTag("calendarEvent-${event.reference.eventId}")
            .clickable(role = Role.Button, onClick = onOpen).padding(8.dp),
        verticalArrangement = Arrangement.Center,
    ) {
        Text(event.title, color = WorkspaceText, style = WorkspaceLabel)
        Text(event.timeLabel, color = WorkspaceText, style = WorkspaceCaption)
    }
}

@Composable
private fun CalendarIcon(
    glyph: String,
    label: String,
    onClick: () -> Unit,
    tag: String = "",
    primary: Boolean = false,
) {
    WorkspaceToolbarButton(
        label,
        background = if (primary) WorkspaceAccent else WorkspaceInput,
        onClick = onClick,
        modifier = if (tag.isEmpty()) Modifier else Modifier.testTag(tag),
    ) {
        if (glyph.isEmpty()) {
            Icon(painterResource(R.drawable.workspace_nav_calendar), null, Modifier.size(20.dp), tint = WorkspaceText)
        } else Text(
            glyph,
            modifier = Modifier.clearAndSetSemantics {},
            color = if (primary) WorkspaceBackground else WorkspaceText,
            style = WorkspaceLabel,
        )
    }
}
