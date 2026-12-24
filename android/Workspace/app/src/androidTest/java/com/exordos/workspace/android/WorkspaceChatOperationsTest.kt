package com.exordos.workspace.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatChannelState
import com.exordos.workspace.android.chat.ChatConversationScreen
import com.exordos.workspace.android.chat.ChatConversationState
import com.exordos.workspace.android.chat.ChatDetailsScreen
import com.exordos.workspace.android.chat.ChatForwardDialog
import com.exordos.workspace.android.chat.ChatForwardState
import com.exordos.workspace.android.chat.ChatForwardTarget
import com.exordos.workspace.android.chat.ChatForwardUi
import com.exordos.workspace.android.chat.ChatHistoryRow
import com.exordos.workspace.android.chat.ChatMessageAction
import com.exordos.workspace.android.chat.ChatTopicList
import com.exordos.workspace.android.chat.ChatTopicMenuAction
import com.exordos.workspace.android.chat.ChatTopicRow
import com.exordos.workspace.android.chat.chatMessageText
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.ChatDetails
import uniffi.workspace_android.ChatDetailsMember
import uniffi.workspace_android.OwnProfilePresence

class WorkspaceChatOperationsTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun channelDetailsShowsTheConfirmedDescriptionAndMemberAndBack() {
        var wentBack = false
        val details = ChatDetails(
            streamId = "reports", title = "Planning", description = "Weekly reports",
            directPeerId = null, peerEmail = null, peerStatus = null, peerPresence = null,
            encrypted = false, color = null, notificationMode = "mentions_only",
            topics = emptyList(),
            members = listOf(ChatDetailsMember("member", "Morgan", "owner", false)),
        )
        compose.setContent { MediaFixture { ChatDetailsScreen(details, null, onBack = { wentBack = true }) } }
        compose.onNodeWithText("Weekly reports").assertIsDisplayed()
        compose.onNodeWithText("Morgan").assertIsDisplayed()
        compose.captureNextFixture("chatDetails", "and-next-chat-details")
        compose.onNodeWithTag("chatBack").performClick()
        compose.runOnIdle { assertEquals(true, wentBack) }
    }

    @Test
    fun topicMenuSelectsTheExactTopicWithoutOpeningItsHistory() {
        var shown: String? = null
        var command: Pair<String, ChatTopicMenuAction>? = null
        val topic = ChatTopicRow("topic-7", "Results", done = true, unreadCount = 0)
        compose.setContent {
            ChatTopicList(
                ChatChannelState("Planning", null, "reports", "", ChatCatalogStatus.Ready, listOf(topic)),
                onOpenTopic = { shown = it.topicId },
                onRetry = {},
                topPadding = 0.dp,
                onManageTopic = { row, action -> command = row.id to action },
            )
        }
        compose.onNodeWithTag("chatTopic-Results").performTouchInput { longClick() }
        compose.onNodeWithTag("chatTopicAction-MarkRead").assertIsNotEnabled()
        compose.onNodeWithTag("chatTopicAction-ToggleDone").performClick()
        compose.runOnIdle {
            assertNull(shown)
            assertEquals("topic-7" to ChatTopicMenuAction.ToggleDone, command)
        }
    }

    @Test
    fun forwardsOnlyAfterCurrentDestinationIsExplicitlyConfirmed() {
        val target = ChatForwardTarget("reports", "topic-7", "Results", "Planning")
        val direct = ChatForwardTarget("peer", null, "Morgan", null)
        var targets by mutableStateOf(listOf(target, direct))
        var forwarded: ChatForwardTarget? = null
        compose.setContent { ChatForwardDialog(targets, onDismiss = {}, onConfirm = { forwarded = it }) }
        compose.onNodeWithTag("chatForwardSearch").performTextInput("res")
        compose.onNodeWithTag("chatForwardTarget-peer").assertDoesNotExist()
        compose.onNodeWithTag("chatForwardTarget-topic-7").performClick()
        compose.runOnIdle {
            assertNull(forwarded)
            targets = listOf(direct)
        }
        compose.onNodeWithTag("chatConfirmForward").assertDoesNotExist()
        compose.runOnIdle { targets = listOf(target, direct) }
        compose.onNodeWithTag("chatForwardTarget-topic-7").performClick()
        compose.onNodeWithTag("chatConfirmForward").performClick()
        compose.runOnIdle { assertEquals(target, forwarded) }
    }

    @Test
    fun forwardOnlyMessageShowsCardAndItsStarCommand() {
        var action: Pair<String, ChatMessageAction>? = null
        val message = ChatHistoryRow.Message(
            "forwarded", null, chatMessageText(null, false, true, "Unsupported message"), null,
            own = false, starred = true,
            forwards = listOf(ChatForwardUi("Morgan", "Planning", "Weekly results")),
        )
        compose.setContent { MediaFixture {
            ChatConversationScreen(
                ChatConversationState("Reports", null, ChatCatalogStatus.Ready, listOf(message), "", false),
                onBack = {}, onDraftChanged = {}, onSend = {}, onRetry = {},
                actions = mapOf("forwarded" to setOf(ChatMessageAction.Unstar)),
                onMessageAction = { id, selected -> action = id to selected },
            )
        } }
        compose.onNodeWithTag("chatForward-forwarded", useUnmergedTree = true).assertIsDisplayed()
        compose.onNodeWithText("Unsupported message").assertDoesNotExist()
        compose.captureNextFixture("chatConversation", "and-next-chat-forward")
        compose.onNodeWithTag("chatMessage-forwarded").performClick()
        compose.onNodeWithTag("chatAction-Unstar").performClick()
        compose.runOnIdle { assertEquals("forwarded" to ChatMessageAction.Unstar, action) }
    }

    @Test
    fun repeatedForwardWhileTheRetainedRequestWaitsDoesNotQueueTwice() = runBlocking {
        val state = ChatForwardState()
        val serverResult = CompletableDeferred<String>()
        var sends = 0
        state.send(this, "message") {
            sends++
            serverResult.await()
        }
        assertTrue(state.pending)
        state.send(this, "message") { error("Repeated forward") }
        serverResult.complete("queued-message")
        yield()
        assertEquals(1, sends)
        assertEquals(false, state.pending)
        assertTrue(state.queued)
    }

    @Test
    fun directHistoryExposesAnExplicitPeerProfileEntry() {
        var opened by mutableStateOf(false)
        val peer = ChatDetails(
            streamId = "direct", title = "Morgan", description = null,
            directPeerId = "peer", peerEmail = "morgan@example.test", peerStatus = "Working remotely",
            peerPresence = OwnProfilePresence.ACTIVE, encrypted = false, color = null,
            notificationMode = "all_messages", topics = emptyList(), members = emptyList(),
        )
        compose.setContent { MediaFixture {
            if (opened) ChatDetailsScreen(peer, null, onBack = { opened = false }, peer = true)
            else {
            ChatConversationScreen(
                ChatConversationState("Morgan", null, ChatCatalogStatus.Ready, emptyList(), "Draft", true),
                onBack = {}, onDraftChanged = {}, onSend = {}, onRetry = {},
                onPeerDetails = { opened = true },
            )
            }
        } }
        compose.onNodeWithTag("chatOpenPeerDetails").performClick()
        compose.onNodeWithText("morgan@example.test").assertIsDisplayed()
        compose.onNodeWithText("Working remotely").assertIsDisplayed()
        compose.captureNextFixture("chatDetails", "and-next-peer-profile")
        compose.onNodeWithTag("chatBack").performClick()
        compose.onNodeWithTag("chatComposer").assertIsDisplayed()
    }
}
