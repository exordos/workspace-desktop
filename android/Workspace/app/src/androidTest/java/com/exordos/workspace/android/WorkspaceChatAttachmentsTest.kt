package com.exordos.workspace.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import com.exordos.workspace.android.chat.ChatAttachmentPreview
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatComposerFiles
import com.exordos.workspace.android.chat.ChatConversationScreen
import com.exordos.workspace.android.chat.ChatConversationState
import com.exordos.workspace.android.chat.ChatDraftSession
import com.exordos.workspace.android.chat.ChatHistoryRow
import com.exordos.workspace.android.chat.ChatMessageDelivery
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.ChatTextDraft
import uniffi.workspace_android.ChatUploadedAttachment
import uniffi.workspace_android.NoHandle
import uniffi.workspace_android.WorkspaceAttachmentInfo

class WorkspaceChatAttachmentsTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun showsFileActionsExplicitlyAndSendsAReadyFileWithoutText() {
        val file = WorkspaceAttachmentInfo("incoming", "brief.pdf", "application/pdf", 84_128uL)
        var previews by mutableStateOf(listOf(ChatAttachmentPreview("pending", "agenda.xlsx", true, sizeBytes = 33_780)))
        var attached = 0
        var sent = 0
        var saved: Pair<String, String>? = null
        var removed: String? = null
        compose.setContent {
            MediaFixture {
                ChatConversationScreen(
                    ChatConversationState(
                        "Материалы проекта", null, ChatCatalogStatus.Ready,
                        listOf(
                            ChatHistoryRow.Message(
                                "message", "Алексей", "Посмотрите новый бриф к встрече.", "10:00",
                                false, attachments = listOf(file),
                            ),
                            ChatHistoryRow.Message(
                                "queued", null, "", "10:01", true, delivery = ChatMessageDelivery.Sending,
                                attachments = listOf(file.copy(id = "outgoing", name = "summary.pdf")),
                            ),
                        ),
                        "", previews.none { it.uploading },
                    ),
                    onBack = {}, onDraftChanged = {}, onSend = { sent++ }, onRetry = {},
                    preparedFiles = previews, onAttach = { attached++ }, onRemoveAttachment = { removed = it },
                    onSaveAttachment = { message, item -> saved = message to item.id },
                )
            }
        }
        compose.runOnIdle { assertNull(saved) }
        compose.onNodeWithTag("chatSend").assertIsNotEnabled()
        compose.onNodeWithTag("chatAttach").performClick()
        compose.captureMediaFixture("chatConversation", "and-media-chat-attachments")
        compose.onNodeWithTag("chatSaveFile-outgoing").assertDoesNotExist()
        compose.onNodeWithTag("chatSaveFile-incoming").performClick()
        compose.onNodeWithTag("chatRemoveFile-pending").performClick()
        compose.runOnIdle {
            assertEquals(1, attached)
            assertEquals("message" to "incoming", saved)
            assertEquals("pending", removed)
            previews = listOf(ChatAttachmentPreview("ready", "draft.txt", false))
        }
        compose.onNodeWithTag("chatSend").assertIsEnabled().performClick()
        compose.runOnIdle { assertEquals(1, sent) }
    }

    @Test
    fun queueRejectionLeavesTextAndKeepsTheExactDraftRevisionForAnotherAction() = runBlocking {
        val draft = ChatDraftSession()
        draft.load { null }
        draft.change("Keep this text")
        val saved = ChatTextDraft("draft", 1uL, "Keep this text")
        val rejected = runCatching {
            draft.sendAttachments(draft.text, { value, old -> assertNull(old); saved.copy(text = value) }) { _, revision ->
                assertEquals(saved, revision)
                error("fixture rejected the queue")
            }
        }
        assertTrue(rejected.isFailure)
        assertEquals(saved.text, draft.text)
        draft.sendAttachments(draft.text, { _, _ -> error("must reuse the same saved revision") }) { text, revision ->
            assertEquals(saved.text, text)
            assertEquals(saved, revision)
            "accepted"
        }
        assertEquals("", draft.text)
    }

    @Test
    fun disposingTheComposerLeavesAcceptedOrRejectedReceiptsForTheSendOperation() = runBlocking {
        val accepted = FakeUpload()
        val first = ChatComposerFiles(this)
        first.prepare({ true }) { _, claim -> claim(accepted) }
        yield()
        val firstSend = first.takeForSend()
        assertEquals(listOf(accepted), firstSend)
        first.clear()
        assertEquals(0, accepted.discarded)
        first.accepted(firstSend)
        assertEquals(1, accepted.closed)

        val rejected = FakeUpload()
        val second = ChatComposerFiles(this)
        second.prepare({ true }) { _, claim -> claim(rejected) }
        yield()
        val otherSend = second.takeForSend()
        assertEquals(listOf(rejected), otherSend)
        second.clear()
        assertEquals(0, rejected.discarded)
        second.rejected(otherSend)
        assertEquals(1, rejected.discarded)
        assertEquals(1, rejected.closed)
    }

    private class FakeUpload : ChatUploadedAttachment(NoHandle) {
        var discarded = 0
        var closed = 0
        override suspend fun discard() { discarded++ }
        override fun close() { closed++ }
    }
}
