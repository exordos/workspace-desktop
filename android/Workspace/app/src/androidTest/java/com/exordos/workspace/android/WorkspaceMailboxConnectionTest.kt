package com.exordos.workspace.android

import androidx.compose.foundation.background
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import com.exordos.workspace.android.mail.WorkspaceMailFolders
import com.exordos.workspace.android.mail.WorkspaceMailboxCatalog
import com.exordos.workspace.android.mail.WorkspaceMailboxConnection
import com.exordos.workspace.android.mail.WorkspaceMailboxConnectionDialog
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceFeatureColorScheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.MailConnectionAttempt
import uniffi.workspace_android.MailConnectionTls
import uniffi.workspace_android.MailMailboxEntry
import uniffi.workspace_android.MailboxConnectionStatus
import uniffi.workspace_android.SectionWriteException

class WorkspaceMailboxConnectionTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun connectsFromFoldersAndShowsTheReturnedMailbox() {
        openFolders(connect = { attempt ->
            assertEquals(993.toUShort(), attempt.imap.port)
            assertEquals(587.toUShort(), attempt.smtp.port)
            assertEquals(MailConnectionTls.IMPLICIT, attempt.imap.tls)
            assertEquals(MailConnectionTls.START_TLS, attempt.smtp.tls)
            assertNull(attempt.username)
            mailbox(attempt)
        })
        openAndFill(captureForm = true)
        compose.onNodeWithTag("mailboxConnectionSubmit").performClick()
        compose.onNodeWithTag("mailboxConnectionDialog").assertDoesNotExist()
        compose.onNodeWithText(ADDRESS).assertExists()
        compose.captureNextFixture("workspaceMailFolders", "mailbox-connection-catalog")
    }

    @Test
    fun checksAfterDismissAndOnlyRetriesTheOriginalUuidWithAReenteredPassword() {
        val writes = mutableListOf<MailConnectionAttempt>()
        val checks = mutableListOf<MailConnectionAttempt>()
        openFolders(
            connect = { attempt ->
                writes += attempt
                if (writes.size == 1) throw SectionWriteException.UnknownOutcome()
                mailbox(attempt)
            },
            verify = { attempt ->
                checks += attempt
                throw SectionWriteException.NotFound()
            },
        )
        openAndFill()
        compose.onNodeWithTag("mailboxConnectionSubmit").performClick()
        compose.onNodeWithTag("mailboxConnectionProblem").assertExists()
        compose.onNodeWithTag("mailboxConnectionClose").performClick()
        compose.onNodeWithTag("mailConnectMailbox").performClick()
        compose.onNodeWithTag("mailboxConnectionPassword").assertDoesNotExist()
        compose.captureNextFixture("mailboxConnectionDialog", "mailbox-connection-verification")
        compose.onNodeWithTag("mailboxConnectionSubmit").performClick()
        compose.onNodeWithTag("mailboxConnectionResubmit").assertIsNotEnabled()
        input("mailboxConnectionPassword", PASSWORD)
        compose.onNodeWithTag("mailboxConnectionResubmit").performScrollTo().performClick()
        compose.onNodeWithText(ADDRESS).assertExists()
        compose.runOnIdle {
            assertEquals(listOf(writes.first()), checks)
            assertEquals(listOf(writes.first(), writes.first()), writes)
        }
    }

    @Test
    fun showsConflictAndReopensWithEmptyFieldsForAnotherSignIn() {
        var owner by mutableStateOf("a")
        val firstAttempts = mutableListOf<MailConnectionAttempt>()
        openFolders(
            owner = { owner },
            connect = { attempt ->
                firstAttempts += attempt
                if (firstAttempts.size == 1) throw SectionWriteException.Conflict()
                throw SectionWriteException.UnknownOutcome()
            },
        )
        openAndFill()
        compose.onNodeWithTag("mailboxConnectionSubmit").performClick()
        compose.onNodeWithTag("mailboxConnectionProblem").assertExists()
        compose.onNodeWithTag("mailboxConnectionSubmit").assertIsNotEnabled()
        input("mailboxConnectionPassword", PASSWORD)
        compose.onNodeWithTag("mailboxConnectionSubmit").performClick()
        compose.onNodeWithTag("mailboxConnectionPassword").assertDoesNotExist()
        compose.runOnIdle { owner = "b" }
        compose.onNodeWithTag("mailboxConnectionDialog").assertDoesNotExist()
        compose.onNodeWithTag("mailConnectMailbox").performClick()
        compose.onNodeWithText(ADDRESS).assertDoesNotExist()
        compose.onNodeWithTag("mailboxConnectionSubmit").assertIsNotEnabled()
        compose.runOnIdle { assertEquals(2, firstAttempts.map { it.id }.distinct().size) }
    }

    @Test
    fun catalogUsesAuthoritativeSnapshotsAndRetainsRowsOnlyForTemporaryFailure() {
        val created = MailMailboxEntry("mailbox", ADDRESS, MailboxConnectionStatus.SYNCING, false)
        val catalog = WorkspaceMailboxCatalog().include(created)
        val unavailable = catalog.apply(SectionRead.Failed(SectionProblem.Unavailable))
        assertTrue(unavailable.refreshFailed)
        assertEquals(listOf(created), unavailable.rows)

        val active = created.copy(status = MailboxConnectionStatus.ACTIVE)
        val retry = unavailable.apply(SectionRead.Data(listOf(active)))
        assertFalse(retry.refreshFailed)
        assertEquals(listOf(active), retry.rows)

        val removed = catalog.apply(SectionRead.Data(emptyList()))
        assertTrue(removed.rows.isEmpty())
        assertFalse(removed.refreshFailed)
        for (problem in listOf(SectionProblem.Denied, SectionProblem.Stale)) {
            val lost = catalog.apply(SectionRead.Failed(problem))
            assertTrue(lost.rows.isEmpty())
            assertTrue(lost.refreshFailed)
        }
    }

    private fun openFolders(
        owner: () -> String = { "a" },
        connect: (MailConnectionAttempt) -> MailMailboxEntry,
        verify: (MailConnectionAttempt) -> MailMailboxEntry = { error("Unexpected verification") },
    ) {
        compose.setContent {
            val current = owner()
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                key(current) {
                    val state = remember { WorkspaceMailboxConnection() }
                    val scope = rememberCoroutineScope()
                    var open by remember { mutableStateOf(false) }
                    var mailboxes by remember { mutableStateOf(emptyList<MailMailboxEntry>()) }
                    val confirmed = state.result
                    LaunchedEffect(confirmed) {
                        if (confirmed != null) {
                            mailboxes = mailboxes + confirmed
                            open = false
                            state.consumeResult()
                        }
                    }
                    WorkspaceMailFolders(
                        emptyList(), onFolder = {}, onBack = {},
                        modifier = Modifier.background(WorkspaceBackground),
                        mailboxes = mailboxes, onConnectMailbox = { open = true },
                        checkingMailboxConnection = state.pending != null,
                    )
                    if (open) {
                        WorkspaceMailboxConnectionDialog(
                            state,
                            onSubmit = { attempt, password ->
                                state.submit(scope, { current == owner() }, attempt, password) { params, secret ->
                                    assertEquals(PASSWORD, secret)
                                    connect(params)
                                }
                            },
                            onVerify = { state.verify(scope, { current == owner() }) { verify(it) } },
                            onClose = { state.dismiss(); open = false },
                        )
                    }
                }
            }
        }
    }

    private fun openAndFill(captureForm: Boolean = false) {
        compose.onNodeWithTag("mailConnectMailbox").performClick()
        compose.onNodeWithTag("mailboxConnectionSubmit").assertIsNotEnabled()
        if (captureForm) compose.captureNextFixture("mailboxConnectionDialog", "mailbox-connection-form")
        input("mailboxConnectionEmail", ADDRESS)
        input("mailboxConnectionPassword", PASSWORD)
        input("mailboxConnectionImapHost", "imap.example.test")
        input("mailboxConnectionSmtpHost", "smtp.example.test")
    }

    private fun input(tag: String, text: String) {
        compose.onNodeWithTag(tag).performScrollTo().performTextInput(text)
    }

    private fun mailbox(attempt: MailConnectionAttempt) =
        MailMailboxEntry(attempt.id, attempt.email, MailboxConnectionStatus.SYNCING, false)

    private companion object {
        const val ADDRESS = "fixture@example.test"
        const val PASSWORD = "fixture-password"
    }
}
