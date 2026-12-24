package com.exordos.workspace.android

import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatConversationScreen
import com.exordos.workspace.android.chat.ChatConversationState
import com.exordos.workspace.android.chat.ChatHistoryRow
import com.exordos.workspace.android.chat.ChatPollCard
import com.exordos.workspace.android.chat.ChatPollComposer
import com.exordos.workspace.android.chat.ChatPollOptionTarget
import com.exordos.workspace.android.chat.ChatPollSubmission
import com.exordos.workspace.android.chat.ChatPollVotersDialog
import com.exordos.workspace.android.chat.ChatStickerPicker
import com.exordos.workspace.android.chat.formatChatInput
import com.exordos.workspace.android.chat.styledChatMessage
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceFeatureColorScheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.ChatPoll
import uniffi.workspace_android.ChatPollChoice
import uniffi.workspace_android.ChatPollQuestion
import uniffi.workspace_android.ChatPollVoter
import uniffi.workspace_android.ChatPollVotersPage
import uniffi.workspace_android.ChatStickerEntry
import uniffi.workspace_android.ChatStickerPage
import uniffi.workspace_android.ChatTextStyle
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException

class WorkspaceChatNextTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun showsUnreadAnchorInTheActualViewportAndKeepsNewerPagingAvailable() {
        val rows = (0..60).map { ChatHistoryRow.Message("$it", null, "Сообщение $it", null, false) }
        var anchor by mutableStateOf<String?>(null)
        var positioned: Pair<String, Set<String>>? = null
        var later = 0
        compose.setContent {
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                ChatConversationScreen(
                    state = ChatConversationState("Обсуждение проекта", null, ChatCatalogStatus.Ready, rows, "", false),
                    onBack = {}, onDraftChanged = {}, onSend = {}, onRetry = {},
                    modifier = Modifier.background(WorkspaceBackground),
                    onLoadLater = { later++ },
                    onFindUnread = { anchor = "44" },
                    unreadBoundary = anchor,
                    jumpToUnread = anchor,
                    onUnreadPositioned = { id, visible -> positioned = id to visible },
                )
            }
        }
        compose.onNodeWithTag("chatLoadLater").performClick()
        compose.onNodeWithTag("chatFindUnread").performClick()
        compose.onNodeWithTag("chatMessage-44").assertIsDisplayed()
        compose.onNodeWithTag("chatUnreadBoundary").assertExists()
        compose.captureNextFixture("chatConversation", "and-chat-next-unread")
        compose.runOnIdle {
            assertEquals(1, later)
            assertEquals("44", positioned?.first)
            assertTrue(positioned?.second?.contains("44") == true)
        }
    }

    @Test
    fun formatsReverseUtf16SelectionAndRendersProjectedEmphasis() {
        assertTrue(WorkspaceTls.isAvailable(compose.activity))
        val input = TextFieldValue("A 🧭 B", TextRange(4, 2))
        val styled = formatChatInput(input, ChatTextStyle.BOLD)
        assertEquals("A **🧭** B", styled.text)
        assertEquals(TextRange(6, 4), styled.selection)
        val display = styledChatMessage(styled.text)
        assertEquals("A 🧭 B", display.text)
        assertEquals(2, display.spanStyles.single().start)
        assertEquals(4, display.spanStyles.single().end)
    }

    @Test
    fun confirmingStickerSendsOnlyTheSelectedCatalogEntry() {
        val sticker = ChatStickerEntry("s1", "Compass", "A blue compass", false)
        val sent = mutableListOf<String>()
        var finished = false
        compose.setContent {
            MaterialTheme {
                ChatStickerPicker(
                    list = { ChatStickerPage(listOf(sticker), null) },
                    load = { throw SectionReadException.NotFound() },
                    favorite = { _, _ -> error("Favorite was not requested") },
                    send = { sent += it }, onSent = { finished = true }, onDismiss = {},
                )
            }
        }
        compose.onNodeWithTag("chatStickerSend").assertIsNotEnabled()
        compose.onNodeWithTag("chatSticker-s1").performClick()
        compose.runOnIdle { assertTrue(sent.isEmpty()) }
        compose.onNodeWithTag("chatStickerSend").performClick()
        compose.runOnIdle {
            assertEquals(listOf("s1"), sent)
            assertTrue(finished)
        }
    }

    @Test
    fun uncertainStickerSendDoesNotOfferAnotherWriteForTheSameSelection() {
        val sticker = ChatStickerEntry("s1", "Compass", "A blue compass", false)
        var sends = 0
        compose.setContent {
            MaterialTheme {
                ChatStickerPicker(
                    list = { ChatStickerPage(listOf(sticker), null) },
                    load = { throw SectionReadException.NotFound() },
                    favorite = { _, _ -> error("Favorite was not requested") },
                    send = {
                        sends++
                        throw SectionWriteException.UnknownOutcome()
                    },
                    onSent = { error("Unconfirmed send") }, onDismiss = {},
                )
            }
        }
        compose.onNodeWithTag("chatSticker-s1").performClick()
        compose.onNodeWithTag("chatStickerSend").performClick()
        compose.onNodeWithTag("chatStickerSend").assertIsNotEnabled()
        compose.onNodeWithTag("chatStickerSearch").assertIsNotEnabled()
        compose.runOnIdle { assertEquals(1, sends) }
    }

    @Test
    fun votingAndInspectingVotersRespectTheExactChoiceCapability() {
        val inspectable = ChatPollChoice("yes", "Да", true, true)
        val anonymous = ChatPollChoice("no", "Нет", false, false)
        val poll = ChatPoll(listOf(ChatPollQuestion("q", "Обсудим план сегодня?", listOf(inspectable, anonymous))), true)
        val votes = mutableListOf<ChatPollOptionTarget>()
        val inspected = mutableListOf<ChatPollOptionTarget>()
        compose.setContent {
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                Box(Modifier.background(WorkspaceBackground).padding(12.dp)) {
                    ChatPollCard("poll", poll, { votes += it }, { inspected += it })
                }
            }
        }
        compose.onNodeWithTag("chatPollVoters-no").assertDoesNotExist()
        compose.captureNextFixture("chatPoll-poll", "and-chat-next-poll")
        compose.onNodeWithTag("chatPollVoters-yes").performClick()
        compose.onNodeWithTag("chatPollVote-no").performClick()
        compose.runOnIdle {
            assertEquals(listOf(ChatPollOptionTarget("poll", "q", "yes", "Да", true)), inspected)
            assertEquals(listOf(ChatPollOptionTarget("poll", "q", "no", "Нет", false)), votes)
        }
    }

    @Test
    fun retainedPollSurvivesDismissAndSavedStateRecreationAndRetriesSameHandle() {
        val released = mutableListOf<String>()
        val sent = mutableListOf<String>()
        var preparations = 0
        var open by mutableStateOf(true)
        val submission = ChatPollSubmission<String> { released += it }
        val restoration = StateRestorationTester(compose)
        restoration.setContent {
            MaterialTheme {
                val scope = rememberCoroutineScope()
                if (open) ChatPollComposer(
                    state = submission,
                    onSubmit = {
                        submission.submit(scope, prepare = { _, _ ->
                            preparations++
                            "prepared-poll"
                        }, send = {
                            sent += it
                            if (sent.size == 1) throw SectionWriteException.UnknownOutcome()
                        })
                    },
                    onDismiss = { open = false },
                )
            }
        }
        compose.onNodeWithTag("chatPollQuestion").performTextInput("Schedule?")
        compose.onNodeWithTag("chatPollOption-0").performTextInput("Today")
        compose.onNodeWithTag("chatPollOption-1").performTextInput("Tomorrow")
        compose.onNodeWithTag("chatPollSend").performClick()
        compose.onNodeWithTag("chatPollDismiss").performClick()
        compose.onNodeWithTag("chatPollSend").assertDoesNotExist()
        compose.runOnIdle { open = true }
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("chatPollQuestion").assertIsNotEnabled()
        compose.onNodeWithTag("chatPollSend").performClick()
        compose.runOnIdle {
            submission.close()
            assertEquals(1, preparations)
            assertEquals(listOf("prepared-poll", "prepared-poll"), sent)
            assertEquals(listOf("prepared-poll"), released)
        }
    }

    @Test
    fun voterNamesAreScopedAndRemovedWhenTheNextPageDeniesAccess() {
        val target = ChatPollOptionTarget("poll", "question", "option", "Yes", true)
        val markers = mutableListOf<String?>()
        compose.setContent {
            MaterialTheme {
                ChatPollVotersDialog(target, load = { marker ->
                    markers += marker
                    if (marker != null) throw SectionReadException.Denied()
                    ChatPollVotersPage(listOf(ChatPollVoter("internal-id", "Ada")), "next")
                }, onDismiss = {})
            }
        }
        compose.onNodeWithText("Ada").assertIsDisplayed()
        compose.onNodeWithText("internal-id").assertDoesNotExist()
        compose.onNodeWithTag("chatPollVotersNext").performClick()
        compose.onNodeWithText("Ada").assertDoesNotExist()
        compose.runOnIdle { assertEquals(listOf(null, "next"), markers) }
    }
}
