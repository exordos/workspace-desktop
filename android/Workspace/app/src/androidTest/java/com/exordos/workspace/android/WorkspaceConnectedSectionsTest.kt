package com.exordos.workspace.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.activity.ComponentActivity
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.espresso.Espresso.pressBack
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.calendar.calendarDayBounds
import com.exordos.workspace.android.calendar.calendarWriteInterval
import com.exordos.workspace.android.calendar.CalendarEditorRoute
import com.exordos.workspace.android.calendar.CalendarEditorState
import com.exordos.workspace.android.calendar.CalendarWriteRequest
import com.exordos.workspace.android.mail.MailDraftEditorState
import com.exordos.workspace.android.mail.MailEditorOpening
import com.exordos.workspace.android.mail.MailEditorRoute
import com.exordos.workspace.android.shell.ConnectedWorkspaceShell
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.WorkspaceSection
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import java.nio.file.Files
import java.time.Duration
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.AndroidSecretStore
import uniffi.workspace_android.ChatTextDraft
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.MailSenderEntry
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WritableCalendarEntry
import uniffi.workspace_android.openProfile

@RunWith(AndroidJUnit4::class)
class WorkspaceConnectedSectionsTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun nativeProfileDeniesReadingFromAnUnconfirmedPresentation() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        assertTrue(WorkspaceTls.isAvailable(context))
        val path = Files.createTempDirectory(context.cacheDir.toPath(), "workspace-section-test")
        val owner = OwnerContext("absent", "https://workspace.example", "organization", "project", "user")
        val profile = runBlocking {
            openProfile(path.toString(), object : AndroidSecretStore {
                override fun load(key: String): String? = null
                override fun save(key: String, value: String) = Unit
                override fun remove(key: String) = Unit
            })
        }
        val retained = WorkspaceEditingSession(profile, owner, 1UL)
        var mounted by mutableStateOf(true)
        try {
            compose.setContent {
                if (mounted) {
                    ConnectedWorkspaceShell(
                        profile, owner, 1UL, 1,
                        setOf(WorkspaceSection.Chat, WorkspaceSection.Mail, WorkspaceSection.Calendar),
                        profileContent = {},
                        retainedEditors = retained,
                    )
                }
            }
            val stale = context.getString(R.string.workspace_section_stale)
            for (section in listOf(WorkspaceSection.Chat, WorkspaceSection.Mail, WorkspaceSection.Calendar)) {
                compose.onNodeWithTag("workspaceTab-${section.name}").performClick()
                compose.waitUntil(5_000) {
                    runCatching { compose.onNodeWithText(stale).assertIsDisplayed() }.isSuccess
                }
            }
            compose.runOnIdle {
                val sender = MailSenderEntry("mailbox", "draft-folder", "sender@example.com")
                retained.openMail(MailEditorRoute.New)
                retained.retainMail(
                    MailEditorRoute.New,
                    MailDraftEditorState(MailEditorOpening(listOf(sender), sender, null), MailEditorRoute.New),
                )
            }
            compose.onNodeWithTag("workspaceMailCompose").assertIsDisplayed()
            compose.onNodeWithTag("workspaceTab-Calendar").assertDoesNotExist()
            compose.runOnIdle { retained.closeMail() }
            compose.onNodeWithTag("workspaceTab-Calendar").assertIsDisplayed()
        } finally {
            compose.runOnIdle {
                mounted = false
                retained.close()
            }
            runBlocking { profile.shutdown() }
            profile.close()
            path.toFile().deleteRecursively()
        }
    }

    @Test
    fun systemBackClosesAnUnavailableCardWithoutClosingTheShell() {
        var closed by mutableStateOf(false)
        compose.setContent {
            if (!closed) {
                WorkspaceSectionProblem(
                    R.string.workspace_section_mail, SectionProblem.NotFound,
                    onBack = { closed = true },
                )
            }
        }
        pressBack()
        compose.runOnIdle { assertTrue(closed) }
    }

    @Test
    fun localDayUsesConsecutiveMidnightsDuringDaylightSavingTransitions() {
        val zone = ZoneId.of("Europe/Paris")
        val (springStart, springEnd) = calendarDayBounds(LocalDate.of(2026, 3, 29), zone)
        val (fallStart, fallEnd) = calendarDayBounds(LocalDate.of(2026, 10, 25), zone)
        assertEquals(23, Duration.between(springStart, springEnd).toHours())
        assertEquals(25, Duration.between(fallStart, fallEnd).toHours())
    }

    @Test
    fun refusesMissingLocalTimeAndPreservesBothOffsetsOfAnExistingEvent() {
        val zone = ZoneId.of("Europe/Berlin")
        val missing = LocalDateTime.of(2026, 3, 29, 2, 15)
        assertNull(calendarWriteInterval(missing, missing.plusHours(2), zone))

        val repeated = LocalDateTime.of(2026, 10, 25, 2, 30)
        val first = Instant.parse("2026-10-25T00:30:00Z")
        val second = Instant.parse("2026-10-25T01:30:00Z")
        val retained = calendarWriteInterval(repeated, repeated, zone, first, second)
        assertEquals(first to second, retained)
        assertEquals(
            first to Instant.parse("2026-10-25T02:30:00Z"),
            calendarWriteInterval(repeated, repeated.plusHours(1), zone),
        )
    }

    @Test
    fun activityRecreationKeepsEditorsAndUnknownRetryButAccountChangeClearsThem() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        assertTrue(WorkspaceTls.isAvailable(context))
        val path = Files.createTempDirectory(context.cacheDir.toPath(), "workspace-editors-test")
        val owner = OwnerContext("a", "https://workspace.example", "organization", "project", "user")
        val profile = runBlocking {
            openProfile(path.toString(), object : AndroidSecretStore {
                override fun load(key: String): String? = null
                override fun save(key: String, value: String) = Unit
                override fun remove(key: String) = Unit
            })
        }
        val original = WorkspaceEditingSession(profile, owner, 1UL)
        val chatDraft = original.chatDraft("stream-a", "topic-a")
        runBlocking { chatDraft.load { ChatTextDraft("stored-draft", 1UL, "Previous text") } }
        val sender = MailSenderEntry("mailbox", "draft-folder", "sender@example.com")
        val mail = MailDraftEditorState(MailEditorOpening(listOf(sender), sender, null), MailEditorRoute.New)
        val route = CalendarEditorRoute(LocalDate.of(2026, 10, 25), null)
        val writes = LinkedBlockingQueue<CalendarWriteRequest>()
        val reply = CompletableDeferred<Unit>()
        val draft = CalendarEditorState(route, ZoneId.of("Europe/Berlin"), listOf(WritableCalendarEntry("calendar", "Work"))) { _, write ->
            writes.put(write)
            reply.await()
            throw SectionWriteException.UnknownOutcome()
        }
        try {
            ActivityScenario.launch(ComponentActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    val viewModel = ViewModelProvider(activity)[EditorFixtureViewModel::class.java]
                    viewModel.editors = original
                    original.openMail(MailEditorRoute.New)
                    original.retainMail(MailEditorRoute.New, mail)
                    mail.fields = mail.fields.copy(body = "In memory")
                    original.openCalendar(route, draft)
                    draft.fields = draft.fields.copy(title = "Team sync")
                    draft.submit(original)
                    draft.submit(original)
                }
                val first = requireNotNull(writes.poll(5, TimeUnit.SECONDS))
                assertNull(writes.poll(100, TimeUnit.MILLISECONDS))
                scenario.onActivity { chatDraft.change("Last keystroke") }
                scenario.recreate()
                scenario.onActivity { activity ->
                    val retained = ViewModelProvider(activity)[EditorFixtureViewModel::class.java].editors
                    assertSame(original, retained)
                    assertSame(draft, retained?.calendarDraft)
                    assertEquals("In memory", retained?.mailDraft?.fields?.body)
                    assertSame(chatDraft, retained?.chatDraft("stream-a", "topic-a"))
                    assertEquals("Last keystroke", chatDraft.text)
                    assertEquals("", retained?.chatDraft("stream-a", "topic-b")?.text)
                    assertTrue(draft.busy)
                }
                reply.complete(Unit)
                for (unused in 0 until 10) {
                    if (draft.retryCreate) break
                    InstrumentationRegistry.getInstrumentation().waitForIdleSync()
                }
                scenario.onActivity {
                    assertTrue(draft.retryCreate)
                    draft.submit(original)
                }
                val second = requireNotNull(writes.poll(5, TimeUnit.SECONDS))
                assertEquals(first.copy(retry = true), second)
                scenario.onActivity { activity ->
                    val state = ViewModelProvider(activity)[EditorFixtureViewModel::class.java]
                    state.editors?.close()
                    state.editors = WorkspaceEditingSession(profile, owner.copy(accountId = "b"), 2UL)
                    assertTrue(state.editors?.presentationKey != original.presentationKey)
                    assertNull(state.editors?.calendarDraft)
                    assertNull(state.editors?.mailDraft)
                    assertEquals("", state.editors?.chatDraft("stream-a", "topic-a")?.text)
                    assertNull(original.mailDraft)
                    assertNull(original.calendarDraft)
                }
            }
        } finally {
            original.close()
            runBlocking { profile.shutdown() }
            profile.close()
            path.toFile().deleteRecursively()
        }
    }
}

class EditorFixtureViewModel : ViewModel() {
    internal var editors: WorkspaceEditingSession? = null

    override fun onCleared() {
        editors?.close()
    }
}
