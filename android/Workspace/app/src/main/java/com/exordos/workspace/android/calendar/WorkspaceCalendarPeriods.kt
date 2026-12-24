package com.exordos.workspace.android.calendar

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.TextStyle

data class CalendarPeriodDay(
    val date: LocalDate,
    val selected: Boolean,
    val inMonth: Boolean,
    val events: List<CalendarEventRow> = emptyList(),
)

/** Показывает полосу недели или сетку месяца с доступным выбором дня. */
@Composable
internal fun CalendarDateGrid(
    dates: List<CalendarPeriodDay>,
    mode: CalendarDisplayMode,
    onDaySelected: (LocalDate) -> Unit,
) {
    val locale = LocalConfiguration.current.locales[0]
    val fullDate = DateTimeFormatter.ofLocalizedDate(FormatStyle.FULL).withLocale(locale)
    val month = mode == CalendarDisplayMode.Month
    val shape = RoundedCornerShape(6.dp)
    Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp).selectableGroup(),
        verticalArrangement = Arrangement.spacedBy(4.dp)) {
        if (month) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                for (day in dates.take(7)) {
                    Text(day.date.dayOfWeek.getDisplayName(TextStyle.SHORT, locale), Modifier.weight(1f),
                        color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 1)
                }
            }
        }
        for (week in dates.chunked(7)) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                for (day in week) {
                    Column(
                        Modifier.weight(1f).heightIn(min = if (month) 48.dp else 58.dp)
                            .clip(shape).background(WorkspaceSurface)
                            .then(if (day.selected) Modifier.border(1.dp, WorkspaceAccent, shape) else Modifier)
                            .testTag("calendarDay-${day.date}")
                            .semantics { contentDescription = fullDate.format(day.date) }
                            .selectable(day.selected, role = Role.Button, onClick = { onDaySelected(day.date) })
                            .padding(horizontal = 5.dp, vertical = 4.dp),
                        horizontalAlignment = if (month) Alignment.Start else Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.Center,
                    ) {
                        if (!month) Text(day.date.dayOfWeek.getDisplayName(TextStyle.SHORT, locale),
                            color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 1)
                        Text(day.date.dayOfMonth.toString(), color = if (day.inMonth) WorkspaceText else WorkspaceSecondary,
                            style = if (month) WorkspaceBody else WorkspaceLabel.copy(fontSize = 20.sp))
                        if (month) {
                            Row(horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                                day.events.map { it.color ?: WorkspaceAccent }.distinct().take(3).forEach { color ->
                                    Box(Modifier.size(6.dp).background(color, CircleShape))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun CalendarPeriodAgenda(
    days: List<CalendarPeriodDay>,
    mode: CalendarDisplayMode,
    onOpenEvent: (CalendarEventReference) -> Unit,
) {
    val locale = LocalConfiguration.current.locales[0]
    val dateLabel = DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM).withLocale(locale)
    val selectedDays = when (mode) {
        CalendarDisplayMode.Month -> days.filter { it.selected }
        else -> days.filter { it.selected || it.events.isNotEmpty() }
    }
    LazyColumn(Modifier.fillMaxWidth().padding(12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        items(selectedDays, key = { it.date.toEpochDay() }) { day ->
            val count = day.events.size
            Column(verticalArrangement = Arrangement.spacedBy(7.dp)) {
                Text(stringResource(R.string.calendar_period_heading, dateLabel.format(day.date),
                    pluralStringResource(R.plurals.calendar_event_count, count, count)),
                    color = WorkspaceSecondary, style = WorkspaceLabel)
                if (day.events.isEmpty()) Text(stringResource(R.string.calendar_empty),
                    color = WorkspaceSecondary, style = WorkspaceBody)
                for (event in day.events) {
                    EventCard(event, onOpen = { onOpenEvent(event.reference) })
                }
            }
        }
    }
}
