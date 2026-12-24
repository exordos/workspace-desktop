package com.exordos.workspace.android.calendar

import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import com.exordos.workspace.android.captureNextFixture
import com.exordos.workspace.android.shell.WorkspaceFeatureColorScheme
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.CalendarDayEntry
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WritableCalendarEntry

class WorkspaceCalendarManagementTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    private val source = WritableCalendarEntry("source", "Personal")
    private val destination = WritableCalendarEntry("destination", "Team")
    private val event = CalendarDayEntry(
        "event", destination.id, "Planning", "2026-10-12T10:30:00Z", "2026-10-12T11:00:00Z",
        null, null, null, null, null,
    )

    @Test
    fun opensEitherCreationRouteFromOneHeaderActionWithoutSubmitting() {
        val openings = mutableListOf<String>()
        compose.setContent {
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                WorkspaceCalendarAgenda(
                    dateLabel = "October 12, 2026", state = CalendarAgendaState.Ready(emptyList()),
                    onPrevious = {}, onNext = {}, onSelectDate = null, onOpenEvent = {},
                    onCreate = { openings += "event" }, onRetry = {},
                    onCreateCalendar = { openings += "calendar" },
                )
            }
        }
        compose.onNodeWithTag("calendarCreateOptions").performClick()
        compose.runOnIdle { assertEquals(emptyList<String>(), openings) }
        compose.onNodeWithTag("calendarCreateCalendar").performClick()
        compose.onNodeWithTag("calendarCreateOptions").performClick()
        compose.onNodeWithTag("calendarCreateEvent").performClick()
        compose.runOnIdle { assertEquals(listOf("calendar", "event"), openings) }
    }

    @Test
    fun verifiesUncertainCreationAfterClosingAndRetriesOnlyTheOriginalId() {
        val writes = mutableListOf<Triple<String, String, Boolean>>()
        val reads = mutableListOf<Pair<String, String>>()
        val creation = CalendarCreationState()
        var shown by mutableStateOf(true)
        compose.setContent {
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                val scope = rememberCoroutineScope()
                if (shown) CreateCalendarDialog(
                    state = creation,
                    onSubmit = {
                        creation.submit(scope,
                            create = { id, name, retry ->
                                writes += Triple(id, name, retry)
                                if (!retry) throw SectionWriteException.UnknownOutcome()
                                WritableCalendarEntry(id, name)
                            },
                            confirm = { id, name ->
                                reads += id to name
                                null
                            },
                        )
                    },
                    onDismiss = { creation.dismiss(); shown = false },
                )
            }
        }
        compose.onNodeWithTag("calendarCreateConfirm").assertIsNotEnabled()
        compose.onNodeWithTag("calendarName").performTextInput("  Project calendar  ")
        compose.captureNextFixture("calendarCreateDialog", "and-calendar-management-create")
        compose.onNodeWithTag("calendarCreateConfirm").performClick()
        compose.onNodeWithTag("calendarManagementProblem").assertExists()
        compose.onNodeWithTag("calendarManagementDismiss").performClick()
        compose.onNodeWithTag("calendarCreateConfirm").assertDoesNotExist()
        compose.runOnIdle { shown = true }
        compose.onNodeWithTag("calendarName").assertIsNotEnabled()
        compose.onNodeWithTag("calendarCreateConfirm").performClick()
        compose.runOnIdle {
            assertEquals(1, writes.size)
            assertEquals(listOf(writes.single().first to "Project calendar"), reads)
        }
        compose.onNodeWithTag("calendarCreateConfirm").performClick()
        compose.runOnIdle {
            assertEquals(writes.first().copy(third = true), writes.last())
            assertEquals(WritableCalendarEntry(writes.first().first, "Project calendar"), creation.result)
        }
    }

    @Test
    fun staleMoveRefreshesTheCardWithoutRetryingTheWrite() {
        val chosen = mutableListOf<String>()
        var refreshes = 0
        compose.setContent {
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                TestMoveDialog(
                    source, listOf(destination),
                    move = { id ->
                        chosen += id
                        throw SectionWriteException.Conflict()
                    },
                    confirm = { error("Unexpected read") },
                    onMoved = { error("Unexpected move") },
                    onRefresh = { refreshes++ },
                    onDismiss = {},
                )
            }
        }
        compose.onNodeWithTag("calendarMoveTarget-${source.id}").assertDoesNotExist()
        compose.onNodeWithTag("calendarMoveConfirm").assertIsNotEnabled()
        compose.onNodeWithTag("calendarMoveTarget-${destination.id}").performClick()
        compose.captureNextFixture("calendarMoveDialog", "and-calendar-management-move")
        compose.runOnIdle { assertEquals(emptyList<String>(), chosen) }
        compose.onNodeWithTag("calendarMoveConfirm").performClick()
        compose.onNodeWithTag("calendarManagementProblem").assertExists()
        compose.onNodeWithTag("calendarMoveConfirm").performClick()
        compose.runOnIdle {
            assertEquals(listOf(destination.id), chosen)
            assertEquals(1, refreshes)
        }
    }

    @Test
    fun verifiesUncertainMoveWithoutAnotherWrite() {
        val writes = mutableListOf<String>()
        val reads = mutableListOf<String>()
        var moved: CalendarDayEntry? = null
        compose.setContent {
            MaterialTheme {
                TestMoveDialog(
                    source, listOf(destination),
                    move = { id ->
                        writes += id
                        throw SectionWriteException.UnknownOutcome()
                    },
                    confirm = { id ->
                        reads += id
                        event.takeIf { reads.size == 2 }
                    },
                    onMoved = { moved = it },
                    onRefresh = {},
                    onDismiss = {},
                )
            }
        }
        compose.onNodeWithTag("calendarMoveTarget-${destination.id}").performClick()
        repeat(2) { compose.onNodeWithTag("calendarMoveConfirm").performClick() }
        compose.onNodeWithTag("calendarManagementProblem").assertExists()
        compose.onNodeWithTag("calendarMoveConfirm").performClick()
        compose.runOnIdle {
            assertEquals(listOf(destination.id), writes)
            assertEquals(listOf(destination.id, destination.id), reads)
            assertEquals(event, moved)
        }
    }

    @Test
    fun originalSnapshotAfterUncertainMoveRefreshesWithoutAnotherWrite() {
        var writes = 0
        var refreshes = 0
        compose.setContent {
            MaterialTheme {
                TestMoveDialog(
                    source, listOf(destination),
                    move = {
                        writes++
                        throw SectionWriteException.UnknownOutcome()
                    },
                    confirm = { event.copy(calendarId = source.id) },
                    onMoved = { error("Event stayed in the original calendar") },
                    onRefresh = { refreshes++ }, onDismiss = {},
                )
            }
        }
        compose.onNodeWithTag("calendarMoveTarget-${destination.id}").performClick()
        repeat(3) { compose.onNodeWithTag("calendarMoveConfirm").performClick() }
        compose.runOnIdle {
            assertEquals(1, writes)
            assertEquals(1, refreshes)
        }
    }

    @Test
    fun dismissingUnknownMoveReopensTheExactDestinationWithReadbackOnly() {
        val state = CalendarMoveState()
        val other = WritableCalendarEntry("different", "Other")
        var shown by mutableStateOf(true)
        val writes = mutableListOf<String>()
        val reads = mutableListOf<String>()
        compose.setContent {
            MaterialTheme {
                if (shown) TestMoveDialog(
                    source, listOf(destination, other),
                    move = {
                        writes += it
                        throw SectionWriteException.UnknownOutcome()
                    },
                    confirm = { id ->
                        reads += id
                        null
                    },
                    onMoved = { error("No move has been verified") },
                    onRefresh = {},
                    onDismiss = { shown = false },
                    state = state,
                )
            }
        }
        compose.onNodeWithTag("calendarMoveTarget-${destination.id}").performClick()
        compose.onNodeWithTag("calendarMoveConfirm").performClick()
        compose.onNodeWithTag("calendarManagementDismiss").performClick()
        compose.onNodeWithTag("calendarMoveConfirm").assertDoesNotExist()
        compose.runOnIdle { shown = true }
        compose.onNodeWithTag("calendarMoveTarget-${other.id}").assertIsNotEnabled()
        compose.onNodeWithTag("calendarMoveConfirm").performClick()
        compose.runOnIdle {
            assertEquals(listOf(destination.id), writes)
            assertEquals(listOf(destination.id), reads)
            assertEquals(source.id, state.pending?.event?.calendarId)
        }
    }

    @Test
    fun ignoresLateCreationAfterThePresentationIsClosed() {
        var shown by mutableStateOf(true)
        val creation = CalendarCreationState()
        val presentation = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        val started = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val completed = CompletableDeferred<Unit>()
        compose.setContent {
            MaterialTheme {
                if (shown) {
                    CreateCalendarDialog(
                        state = creation,
                        onSubmit = {
                            creation.submit(presentation,
                                create = { id, name, _ ->
                                    started.complete(Unit)
                                    try { withContext(NonCancellable) { release.await() } }
                                    finally { completed.complete(Unit) }
                                    WritableCalendarEntry(id, name)
                                },
                                confirm = { _, _ -> error("Unexpected read") },
                            )
                        },
                        onDismiss = {},
                    )
                }
            }
        }
        try {
            compose.onNodeWithTag("calendarName").performTextInput("Personal")
            compose.onNodeWithTag("calendarCreateConfirm").performClick()
            compose.waitUntil(5_000) { started.isCompleted }
            compose.runOnIdle { shown = false; presentation.cancel() }
            compose.onNodeWithTag("calendarCreateConfirm").assertDoesNotExist()
        } finally {
            presentation.cancel()
            release.complete(Unit)
        }
        compose.waitUntil(5_000) { completed.isCompleted }
        compose.runOnIdle { assertNull(creation.result) }
    }

    @Composable
    private fun TestMoveDialog(
        source: WritableCalendarEntry,
        destinations: List<WritableCalendarEntry>,
        move: suspend (String) -> CalendarDayEntry,
        confirm: suspend (String) -> CalendarDayEntry?,
        onMoved: (CalendarDayEntry) -> Unit,
        onRefresh: () -> Unit,
        onDismiss: () -> Unit,
        state: CalendarMoveState = remember { CalendarMoveState() },
    ) {
        val scope = rememberCoroutineScope()
        val moved = state.result
        LaunchedEffect(moved) {
            if (moved != null) {
                state.consumeResult()
                onMoved(moved)
            }
        }
        MoveCalendarEventDialog(
            state = state,
            source = source,
            destinations = destinations,
            onSubmit = { destination ->
                state.submit(
                    scope,
                    selection = destination?.let { CalendarMoveAttempt(event.copy(calendarId = source.id), source, it) },
                    move = { move(it.destination.id) },
                    confirm = { confirm(it.destination.id) },
                )
            },
            onRefresh = onRefresh,
            onDismiss = { state.refreshed(); onDismiss() },
        )
    }
}
