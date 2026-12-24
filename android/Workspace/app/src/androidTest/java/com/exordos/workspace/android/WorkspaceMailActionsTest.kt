package com.exordos.workspace.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import com.exordos.workspace.android.mail.OutgoingMailboxChooser
import com.exordos.workspace.android.mail.WorkspaceMailActions
import com.exordos.workspace.android.mail.WorkspaceMailFolderCreation
import com.exordos.workspace.android.mail.WorkspaceMailFolderCreationDialog
import com.exordos.workspace.android.mail.WorkspaceMailFolderTarget
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.MailDelivery
import uniffi.workspace_android.MailFolderEntry
import uniffi.workspace_android.MailFolderKind
import uniffi.workspace_android.MailMessageAction
import uniffi.workspace_android.MailMessageEntry
import uniffi.workspace_android.MailOutgoingMailboxEntry
import uniffi.workspace_android.SectionWriteException

class WorkspaceMailActionsTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun changesReadAndStarToTheOppositeOfTheLastConfirmedFlags() {
        var row by mutableStateOf(mailRow())
        val changes = mutableListOf<MailMessageAction>()
        compose.setContent {
            WorkspaceMailActions(row, MailFolderKind.INBOX, false, { emptyList() }) { changes += it }
        }

        menu("mailActionRead")
        menu("mailActionStar")
        compose.runOnIdle {
            assertEquals(listOf(MailMessageAction.Read(true), MailMessageAction.Star(true)), changes)
            row = row.copy(unread = false, starred = true)
        }
        menu("mailActionRead")
        menu("mailActionStar")
        compose.runOnIdle {
            assertEquals(listOf(MailMessageAction.Read(false), MailMessageAction.Star(false)), changes.takeLast(2))
        }
    }

    @Test
    fun moveReadsDestinationsAndOnlySubmitsThePickedFolder() {
        val changes = mutableListOf<MailMessageAction>()
        compose.setContent {
            WorkspaceMailActions(mailRow(), MailFolderKind.INBOX, false,
                {
                    listOf(
                        MailFolderEntry("target", "mailbox", "Projects", false, MailFolderKind.CUSTOM, 0uL),
                        MailFolderEntry("trash", "mailbox", "Trash", false, MailFolderKind.TRASH, 0uL),
                    )
                },
            ) { changes += it }
        }
        menu("mailActionMove")
        compose.runOnIdle { assertTrue(changes.isEmpty()) }
        compose.onNodeWithTag("mailMoveTarget-trash").assertDoesNotExist()
        compose.onNodeWithTag("mailConfirmMove").assertIsNotEnabled()
        compose.onNodeWithTag("mailMoveTarget-target").performClick()
        compose.runOnIdle { assertTrue(changes.isEmpty()) }
        compose.onNodeWithTag("mailConfirmMove").performClick()
        compose.runOnIdle { assertEquals(listOf(MailMessageAction.Move("target")), changes) }
    }

    @Test
    fun trashAndRestoreWaitForConfirmationAndAppearOnlyInTheirFolder() {
        var kind by mutableStateOf(MailFolderKind.INBOX)
        val changes = mutableListOf<MailMessageAction>()
        compose.setContent {
            WorkspaceMailActions(mailRow(), kind, false, { emptyList() }) { changes += it }
        }
        compose.onNodeWithTag("mailActions").performClick()
        compose.onNodeWithTag("mailActionRestore").assertDoesNotExist()
        compose.onNodeWithTag("mailActionTrash").performClick()
        compose.runOnIdle { assertTrue(changes.isEmpty()) }
        compose.onNodeWithTag("mailConfirmAction").performClick()
        compose.runOnIdle {
            assertEquals(listOf(MailMessageAction.Trash), changes)
            kind = MailFolderKind.TRASH
        }
        compose.onNodeWithTag("mailActions").performClick()
        compose.onNodeWithTag("mailActionTrash").assertDoesNotExist()
        compose.onNodeWithTag("mailActionRestore").performClick()
        compose.runOnIdle { assertEquals(1, changes.size) }
        compose.onNodeWithTag("mailConfirmAction").performClick()
        compose.runOnIdle { assertEquals(listOf(MailMessageAction.Trash, MailMessageAction.Restore), changes) }
    }

    @Test
    fun selectsOnlyTheRequestedOutgoingMailbox() {
        val first = MailOutgoingMailboxEntry("a", "fixture-a@example.test")
        val second = MailOutgoingMailboxEntry("b", null)
        var selected by mutableStateOf(first)
        compose.setContent {
            OutgoingMailboxChooser(listOf(first, second), selected) { id ->
                selected = listOf(first, second).single { it.mailboxId == id }
            }
        }
        compose.onNodeWithTag("mailOutgoingMailbox").performClick()
        compose.onNodeWithTag("mailOutgoingMailbox-b").performClick()
        compose.runOnIdle { assertEquals(second, selected) }
    }

    @Test
    fun createsOnlyTheChosenMailboxAndRetriesUnknownWriteWithSameUuidAndName() {
        val operation = WorkspaceMailFolderCreation()
        val submitted = mutableListOf<Triple<String, String?, String>>()
        val targets = listOf(WorkspaceMailFolderTarget(null, "Workspace"), WorkspaceMailFolderTarget("mailbox", "team@example.test"))
        compose.setContent {
            val scope = rememberCoroutineScope()
            WorkspaceMailFolderCreationDialog(operation, targets, onCreate = {
                operation.start(scope, authorized = { true }) { id, mailbox, title ->
                    submitted += Triple(id, mailbox, title)
                    if (submitted.size == 1) throw SectionWriteException.UnknownOutcome()
                    MailFolderEntry(id, mailbox, title, false, MailFolderKind.CUSTOM, 0uL)
                }
            }, onClose = {})
        }
        compose.onNodeWithTag("mailConfirmCreateFolder").assertIsNotEnabled()
        compose.onNodeWithTag("mailFolderTarget-mailbox").performClick()
        compose.onNodeWithTag("mailFolderName").performTextInput("Projects")
        compose.runOnIdle { assertTrue(submitted.isEmpty()) }
        compose.onNodeWithTag("mailConfirmCreateFolder").performClick()
        compose.onNodeWithTag("mailFolderName").assertIsNotEnabled()
        compose.onNodeWithTag("mailConfirmCreateFolder").performClick()
        compose.runOnIdle {
            assertEquals(2, submitted.size)
            assertEquals(submitted.first(), submitted.last())
            assertEquals("mailbox", operation.result?.mailboxId)
            assertEquals("Projects", operation.result?.title)
        }
    }

    private fun menu(tag: String) {
        compose.onNodeWithTag("mailActions").performClick()
        compose.onNodeWithTag(tag).performClick()
    }

    private fun mailRow() = MailMessageEntry(
        "message", "source", "mailbox", "Sender", "Subject", "Preview", null, "2026-12-24T10:00:00Z",
        unread = true, starred = false, attachmentCount = 0uL, delivery = MailDelivery.RECEIVED,
    )
}
