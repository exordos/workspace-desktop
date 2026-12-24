package com.exordos.workspace.android.calendar

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalConfiguration
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.shell.WorkspacePresentation
import com.exordos.workspace.android.shell.WorkspaceSection
import com.exordos.workspace.android.shell.WorkspaceShell
import com.exordos.workspace.android.shell.WorkspaceShellState
import java.io.File
import java.time.Duration
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.CalendarDayEntry
import uniffi.workspace_android.WritableCalendarEntry
import uniffi.workspace_android.calendarCanReplaceParticipants

class WorkspaceCalendarTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun usesLocalWeekAndMonthBoundariesAndHalfOpenIntervals() {
        val zone = ZoneId.of("Europe/Berlin")
        val day = LocalDate.of(2026, 3, 29)
        val week = calendarPeriod(day, CalendarDisplayMode.Week)
        assertEquals(LocalDate.of(2026, 3, 23), week.firstDay)
        assertEquals(LocalDate.of(2026, 3, 30), week.endExclusive)
        val (from, to) = week.bounds(zone)
        assertEquals(167L, Duration.between(from, to).toHours())
        val month = calendarPeriod(day, CalendarDisplayMode.Month)
        assertEquals(LocalDate.of(2026, 2, 23), month.firstDay)
        assertEquals(LocalDate.of(2026, 4, 6), month.endExclusive)
        assertEquals(LocalDate.of(2026, 2, 28), calendarShift(day.withDayOfMonth(31), CalendarDisplayMode.Month, false))
        val (midnight, _) = calendarDayBounds(day, zone)
        assertFalse(calendarOverlapsDay(midnight.minusSeconds(1800), midnight, day, zone))
        assertTrue(calendarOverlapsDay(midnight.minusSeconds(1800), midnight.plusSeconds(1), day, zone))
        val persisted = LocalDate.of(2026, 10, 14)
        assertTrue(calendarHeaderDate(persisted, CalendarDisplayMode.Day, Locale.forLanguageTag("ru-RU"))
            .contains("14 октября 2026"))
    }

    @Test
    fun selectsWeekAndMonthDatesAndOpensTheEventOnTheSelectedDate() {
        var date by mutableStateOf(LocalDate.of(2026, 10, 14))
        var mode by mutableStateOf(CalendarDisplayMode.Day)
        var opened: CalendarEventReference? = null
        val eventDate = LocalDate.of(2026, 10, 16)
        val target = CalendarEventReference("calendar", "event")
        val fixture = CalendarEventRow(target, "Planning", "10:00 – 11:00", Color(0xFF649DEF))
        val todayFixture = fixture.copy(reference = CalendarEventReference("calendar", "today"),
            title = "Team sync", timeLabel = "12:00 – 13:00", color = Color(0xFF9E87DE))
        compose.setContent {
            WorkspaceShell(calendarShell, onSectionSelected = {}) {
            val days = calendarPeriod(date, mode).dates.map {
                CalendarPeriodDay(it, it == date, it.month == date.month,
                    when (it) {
                        eventDate -> listOf(fixture)
                        LocalDate.of(2026, 10, 14) -> listOf(todayFixture)
                        else -> emptyList()
                    })
            }
            val dateLabel = calendarHeaderDate(date, mode, LocalConfiguration.current.locales[0])
            WorkspaceCalendarAgenda(dateLabel,
                if (mode == CalendarDisplayMode.Day) CalendarAgendaState.Ready((8..17).map { hour ->
                    CalendarAgendaSlot(hour.toString(), "$hour:00", if (hour == 12) listOf(todayFixture) else emptyList())
                }) else CalendarAgendaState.PeriodReady(days), onPrevious = { date = calendarShift(date, mode, false) },
                onNext = { date = calendarShift(date, mode, true) },
                onSelectDate = {}, onOpenEvent = { opened = it }, onCreate = {}, onRetry = {},
                mode = mode, availableModes = CalendarDisplayMode.entries.toSet(),
                onModeSelected = { mode = it }, onDaySelected = { date = it })
            }
        }
        capture("and-next-visual-cal-day", "workspaceShell")
        compose.onNodeWithTag("calendarMode-Week").performClick().assertIsSelected()
        compose.onNodeWithTag("calendarDay-2026-10-12").assertIsDisplayed()
        capture("and-next-visual-cal-week", "workspaceShell")
        compose.onNodeWithTag("calendarMode-Month").performClick().assertIsSelected()
        compose.onNodeWithTag("calendarDay-$eventDate").performClick().assertIsSelected()
        capture("and-next-visual-cal-month", "workspaceShell")
        compose.onNodeWithTag("calendarEvent-event").performClick()
        compose.runOnIdle { assertEquals(target, opened) }
    }

    @Test
    fun onlyTheOrganizerMaySendAValidatedReplacementRoster() {
        val event = CalendarDayEntry("event", "calendar", "Planning", "2026-10-16T08:00:00Z",
            "2026-10-16T09:00:00Z", null, null, "organizer", listOf("peer"), true)
        assertFalse(calendarCanReplaceParticipants(event, "peer"))
        assertFalse(calendarCanReplaceParticipants(event.copy(participantIds = null), "organizer"))
        val route = CalendarEditorRoute(LocalDate.of(2026, 10, 16), event)
        val model = CalendarEditorState(route, ZoneId.of("Europe/Berlin"), listOf(WritableCalendarEntry("calendar", "Work")), "organizer")
        assertTrue(model.mayChangeParticipants)
        assertTrue(model.canSubmitParticipants(null))
        assertEquals(Instant.parse(event.startsAt), model.interval?.first)
        model.fields = model.fields.copy(participants = setOf("other"))
        assertFalse(model.canSubmitParticipants(setOf("peer")))
        assertTrue(model.canSubmitParticipants(setOf("other")))
        model.fields = model.fields.copy(participants = emptySet(), participantsCanEdit = false)
        assertTrue(model.canSubmitParticipants(setOf("other")))
    }

    @Test
    fun legacyCardOffersOrdinaryEditWithoutAnEditableRoster() {
        val event = CalendarDayEntry("old", "calendar", "Legacy", "2026-10-16T08:00:00Z",
            "2026-10-16T09:00:00Z", null, null, null, null, null)
        val route = CalendarEditorRoute(LocalDate.of(2026, 10, 16), event)
        val model = CalendarEditorState(route, ZoneId.of("Europe/Berlin"), listOf(WritableCalendarEntry("calendar", "Work")), "current")
        assertFalse(model.mayChangeParticipants)
        var editorOpen by mutableStateOf(false)
        compose.setContent {
            WorkspaceShell(calendarShell, onSectionSelected = {}) {
                if (editorOpen) {
                    WorkspaceCalendarEditor(model.fields, emptyList(), true, false, null, false,
                        { model.fields = it }, {}, {}, showParticipants = model.mayChangeParticipants)
                } else {
                    WorkspaceCalendarEvent(CalendarEventDetails(event.title, "10:00 – 11:00", "Work", null, null),
                        onBack = {}, onEdit = { editorOpen = true }.takeIf { model.calendars.any { it.id == event.calendarId } })
                }
            }
        }
        compose.onNodeWithTag("calendarEdit").performClick()
        compose.onNodeWithTag("calendarEditorTitle").performTextReplacement("Legacy updated")
        compose.onNodeWithTag("calendarParticipantQuery").assertDoesNotExist()
        compose.runOnIdle {
            assertEquals("Legacy updated", model.fields.title)
            assertTrue(model.canSubmitParticipants(null))
        }
    }

    @Test
    fun picksAndRemovesAnAvailableParticipantWithoutLosingOtherFields() {
        val initialStart = LocalDate.of(2026, 10, 16).atTime(10, 0)
        var fields by mutableStateOf(CalendarEditorFields("Planning", "calendar", initialStart, initialStart.plusHours(1)))
        compose.setContent {
            WorkspaceShell(calendarShell, onSectionSelected = {}) {
                WorkspaceCalendarEditor(fields, listOf(CalendarEditorOption("calendar", "Work")), false, false,
                    null, false, { fields = it }, {}, {}, showParticipants = true, participantPickerEnabled = true,
                    participantOptions = listOf(CalendarEditorOption("peer", "Alice Example")))
            }
        }
        compose.onNodeWithTag("calendarParticipantQuery").performTextInput("Alice")
        compose.onNodeWithTag("calendarParticipantChoice-peer").performClick()
        compose.onNodeWithTag("calendarParticipantsCanEdit").performClick()
        compose.runOnIdle { assertTrue(fields.participantsCanEdit) }
        capture("and-cal-editor", "workspaceShell")
        compose.onNodeWithTag("calendarParticipantSelected-peer").performClick()
        compose.runOnIdle {
            assertEquals(emptySet<String>(), fields.participants)
            assertFalse(fields.participantsCanEdit)
            assertEquals(initialStart, fields.starts)
            assertEquals("Planning", fields.title)
        }
    }

    /** Сохраняет кадры фикстуры для локального сравнения с Figma по флагу прогона. */
    private fun capture(name: String, tag: String) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        if (InstrumentationRegistry.getArguments().getString("captureWorkspaceCalendar") != "true") return
        val bitmap = compose.onNodeWithTag(tag).captureToImage().asAndroidBitmap()
        File(instrumentation.targetContext.filesDir, "$name.png").outputStream().use { output ->
            check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, output))
        }
    }
}

private val calendarShell = WorkspaceShellState(
    WorkspacePresentation("calendar-fixture", 1uL, 1), WorkspaceSection.Calendar, WorkspaceSection.entries.toSet(),
)
