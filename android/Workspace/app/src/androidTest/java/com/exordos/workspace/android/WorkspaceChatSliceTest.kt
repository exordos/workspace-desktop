package com.exordos.workspace.android

import android.app.Application
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.auth.WorkspaceProfileViewModel
import com.exordos.workspace.android.auth.readyToRoute
import com.exordos.workspace.android.chat.DirectChatPicker
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatConversationScreen
import com.exordos.workspace.android.chat.ChatConversationState
import com.exordos.workspace.android.chat.ChatHistoryRow
import com.exordos.workspace.android.chat.ChatDraftSession
import com.exordos.workspace.android.chat.ChatMessageAction
import com.exordos.workspace.android.chat.ChatQuoteUi
import com.exordos.workspace.android.chat.isChatMessageVisible
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.WorkspacePresentation
import com.exordos.workspace.android.shell.WorkspaceSection
import com.exordos.workspace.android.shell.WorkspaceShell
import com.exordos.workspace.android.shell.WorkspaceShellState
import java.io.File
import java.nio.file.Files
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.DirectChatPeer
import uniffi.workspace_android.AndroidSecretStore
import uniffi.workspace_android.ChatTextDraft
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.chatCatalogMatches
import uniffi.workspace_android.openProfile

@RunWith(AndroidJUnit4::class)
class WorkspaceChatSliceTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun nativeCatalogSearchUsesCoreRules() {
        assertTrue(chatCatalogMatches("  КОМАНДА  ", "Моя команда"))
        assertFalse(chatCatalogMatches("   календарь  ", "Моя команда"))
    }

    @Test
    fun keepsClippedEdgesOutOfReadTracking() {
        assertFalse(isChatMessageVisible(-90, 100, 0, 400))
        assertFalse(isChatMessageVisible(390, 100, 0, 400))
        assertTrue(isChatMessageVisible(-30, 100, 0, 400))
        assertTrue(isChatMessageVisible(-400, 900, 0, 400))
    }

    @Test
    fun pickerReturnsTheDirectoryIdentifier() {
        val peer = DirectChatPeer("directory-id", "Анна Волкова", "anna@example.com")
        var selected: DirectChatPeer? = null
        compose.setContent {
            ChatShellFixture {
                DirectChatPicker("", listOf(peer), false, null, {}, { selected = it }, {})
            }
        }
        compose.onNodeWithTag("chatPeerSearch").assertIsDisplayed()
        capture("and-chat-peer-picker")
        compose.onNodeWithTag("chatPeer-directory-id").performClick()
        compose.runOnIdle { assertEquals(peer, selected) }
    }

    @Test
    fun directorySelectionIsDisabledDuringAnOpenRequest() {
        val peer = DirectChatPeer("directory-id", "Анна Волкова", null)
        compose.setContent {
            DirectChatPicker("", listOf(peer), true, null, {}, {}, {})
        }
        compose.onNodeWithTag("chatPeer-directory-id").assertIsNotEnabled()
    }

    @Test
    fun deletingAMessageRequiresExplicitConfirmation() {
        var commands = 0
        compose.setContent {
            ChatShellFixture {
                ChatConversationScreen(
                    ChatConversationState(
                        "Команда", null, ChatCatalogStatus.Ready,
                        listOf(ChatHistoryRow.Message("m", null, "Сообщение", null, true)),
                        "", false,
                    ),
                    onBack = {},
                    onDraftChanged = {},
                    onSend = {},
                    onRetry = {},
                    actions = mapOf("m" to ChatMessageAction.entries.toSet()),
                    onMessageAction = { id, action ->
                        assertEquals("m", id)
                        assertEquals(ChatMessageAction.Delete, action)
                        commands++
                    },
                )
            }
        }
        compose.onNodeWithTag("chatMessage-m").performClick()
        compose.onNodeWithTag("chatAction-Delete").assertIsDisplayed()
        capture("and-chat-message-menu", includePopup = true)
        compose.onNodeWithTag("chatAction-Delete").performClick()
        compose.runOnIdle { assertEquals(0, commands) }
        compose.onNodeWithTag("chatConfirmDelete").performClick()
        compose.runOnIdle { assertEquals(1, commands) }
    }

    @Test
    fun rendersQuoteContextAndReplySeparately() {
        compose.setContent {
            ChatShellFixture {
                ChatConversationScreen(
                    ChatConversationState(
                        "Команда", null, ChatCatalogStatus.Ready,
                        listOf(ChatHistoryRow.Message(
                            "reply", null, "Встреча в среду", null, true,
                            quotes = listOf(ChatQuoteUi("Анна Волкова", "Когда встреча?")),
                        )),
                        "", false,
                    ),
                    onBack = {}, onDraftChanged = {}, onSend = {}, onRetry = {},
                )
            }
        }
        compose.onNodeWithTag("chatQuote-reply").assertIsDisplayed()
        compose.onNodeWithText("Когда встреча?").assertIsDisplayed()
        compose.onNodeWithText("Встреча в среду").assertIsDisplayed()
        capture("and-chat-reply")
    }

    @Test
    fun showsCommandFailureAndKeepsBackAvailable() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val problem = context.getString(R.string.workspace_section_unavailable)
        var closed = false
        compose.setContent {
            ChatShellFixture {
                ChatConversationScreen(
                    ChatConversationState("Команда", null, ChatCatalogStatus.Ready, emptyList(), "Мой ответ", true),
                    onBack = { closed = true }, onDraftChanged = {}, onSend = {}, onRetry = {},
                    commandProblem = problem,
                )
            }
        }
        compose.onNodeWithText(problem).assertIsDisplayed()
        compose.onNodeWithText("Мой ответ").assertIsDisplayed()
        compose.runOnIdle { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.runOnIdle { assertTrue(closed) }
    }

    @Test
    fun failedSendKeepsDraftAndImmediateFlushUsesNewestText() = runBlocking {
        val persisted = ChatTextDraft("stored-draft", 1UL, "Before")
        val draft = ChatDraftSession()
        draft.load { persisted }
        draft.change("Before send")
        val result = runCatching {
            draft.send(draft.text, { value, previous ->
                assertEquals(persisted, previous)
                ChatTextDraft(persisted.id, 2UL, value)
            }) { _, _ -> throw SectionWriteException.Unavailable() }
        }
        assertTrue(result.exceptionOrNull() is SectionWriteException.Unavailable)
        assertEquals("Before send", draft.text)
        draft.change("Latest before leaving")
        draft.flush { value, previous ->
            assertEquals(ChatTextDraft(persisted.id, 2UL, "Before send"), previous)
            assertEquals("Latest before leaving", value)
            ChatTextDraft(persisted.id, 3UL, value)
        }
        assertFalse(draft.dirty)
        assertEquals("Latest before leaving", draft.text)
    }

    @Test
    fun incomingLinkWaitsForFinalEditBeforeChangingAccount() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        assertTrue(WorkspaceTls.isAvailable(context))
        val directory = Files.createTempDirectory(context.cacheDir.toPath(), "workspace-chat-link-test")
        val profile = openProfile(directory.toString(), object : AndroidSecretStore {
            override fun load(key: String): String? = null
            override fun save(key: String, value: String) = Unit
            override fun remove(key: String) = Unit
        })
        val ownerA = OwnerContext("a", "https://a.example", "org-a", "project", "user-a")
        val ownerB = ownerA.copy(accountId = "b", server = "https://b.example", organizationId = "org-b")
        val original = WorkspaceEditingSession(profile, ownerA, 1UL)
        val next = WorkspaceEditingSession(profile, ownerB, 2UL)
        try {
            val intents = WorkspaceProfileViewModel(context.applicationContext as Application)
            val draft = original.chatDraft("stream-a", "topic-a")
            val saved = ChatTextDraft("draft-a", 1UL, "Before")
            draft.load { saved }
            draft.change("Last edit before link")
            val address = "ew://open/org/b.example/project/project/stream/stream-b/topic/topic-b"
            intents.acceptIntent(Intent(Intent.ACTION_VIEW, Uri.parse(address)))
            assertNull(intents.pendingLink.readyToRoute(original))
            val ready = async(start = CoroutineStart.UNDISPATCHED) {
                snapshotFlow { intents.pendingLink.readyToRoute(original) }.filterNotNull().first()
            }
            assertFalse(ready.isCompleted)
            val finishWrite = CompletableDeferred<Unit>()
            val writing = async(start = CoroutineStart.UNDISPATCHED) {
                draft.flush { value, previous ->
                    assertEquals("Last edit before link", value)
                    assertEquals(saved, previous)
                    finishWrite.await()
                    ChatTextDraft(saved.id, 2UL, value)
                }
            }
            draft.change(saved.text)
            assertFalse(draft.dirty)
            assertNull(intents.pendingLink.readyToRoute(original))
            Snapshot.sendApplyNotifications()
            assertFalse(ready.isCompleted)
            finishWrite.complete(Unit)
            writing.await()
            assertTrue(draft.dirty)
            assertNull(intents.pendingLink.readyToRoute(original))
            draft.flush { value, previous ->
                assertEquals(saved.text, value)
                assertEquals(ChatTextDraft(saved.id, 2UL, "Last edit before link"), previous)
                ChatTextDraft(saved.id, 3UL, value)
            }
            Snapshot.sendApplyNotifications()
            assertEquals(address, withTimeout(2_000) { ready.await() }.address)
            original.close()
            assertEquals("", next.chatDraft("stream-a", "topic-a").text)
        } finally {
            next.close()
            original.close()
            profile.shutdown()
            profile.close()
            directory.toFile().deleteRecursively()
        }
    }

    private fun capture(name: String, includePopup: Boolean = false) {
        if (InstrumentationRegistry.getArguments().getString("captureWorkspaceSections") != "true") return
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val directory = requireNotNull(instrumentation.targetContext.getExternalFilesDir(null))
        val bitmap = if (includePopup) requireNotNull(instrumentation.uiAutomation.takeScreenshot())
        else compose.onNodeWithTag("workspaceShell").captureToImage().asAndroidBitmap()
        try {
            File(directory, "$name.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        } finally {
            bitmap.recycle()
        }
    }
}

@Composable
private fun ChatShellFixture(content: @Composable () -> Unit) {
    WorkspaceShell(
        WorkspaceShellState(
            WorkspacePresentation("chat-fixture", 1UL, 1),
            WorkspaceSection.Chat,
            setOf(WorkspaceSection.Chat),
            showBottomBar = false,
        ),
        onSectionSelected = {},
    ) { content() }
}
