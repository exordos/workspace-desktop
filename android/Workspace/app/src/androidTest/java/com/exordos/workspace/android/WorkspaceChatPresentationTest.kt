package com.exordos.workspace.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatConversationScreen
import com.exordos.workspace.android.chat.ChatConversationState
import com.exordos.workspace.android.chat.ChatHistoryRow
import com.exordos.workspace.android.chat.ChatMessageAction
import com.exordos.workspace.android.chat.ChatMessageDelivery
import com.exordos.workspace.android.chat.ChatReactionUi
import com.exordos.workspace.android.chat.chatRowsWithDates
import com.exordos.workspace.android.shell.WorkspacePresentation
import com.exordos.workspace.android.shell.WorkspaceSection
import com.exordos.workspace.android.shell.WorkspaceShell
import com.exordos.workspace.android.shell.WorkspaceShellState
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.chatDefaultQuickReactions
import uniffi.workspace_android.chatQuickReactions

class WorkspaceChatPresentationTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun composerOnlyShowsAvailableActionsAndHidesOnResolvedTopic() {
        var draft by mutableStateOf("")
        var resolved by mutableStateOf(false)
        var stickers = 0
        var sent = 0
        compose.setContent {
            WorkspaceShell(shell, onSectionSelected = {}) {
                ChatConversationScreen(
                    ChatConversationState("Команда", "Тема", ChatCatalogStatus.Ready, emptyList(), draft, true,
                        composerVisible = !resolved, topicResolved = resolved),
                    onBack = {}, onDraftChanged = { draft = it }, onSend = { sent++ }, onRetry = {},
                    onAddSticker = { stickers++ },
                )
            }
        }
        compose.onNodeWithTag("chatSend").assertDoesNotExist()
        compose.onNodeWithTag("chatAttach").assertDoesNotExist()
        compose.onNodeWithTag("chatComposerActions").performClick()
        compose.runOnIdle { assertEquals(1, stickers) }
        compose.onNodeWithTag("chatComposer").performClick().performTextInput("Черновик")
        compose.onNodeWithTag("chatSend").assertIsEnabled().performClick()
        compose.runOnIdle {
            assertEquals(1, sent)
            assertEquals("Черновик", draft)
            resolved = true
        }
        compose.onNodeWithTag("chatResolvedTopic").assertIsDisplayed()
        compose.onNodeWithTag("chatComposer").assertDoesNotExist()
    }

    @Test
    fun groupsByAuthorIdAndExposesConfirmedStatusAndSelectedReaction() {
        val older = ChatHistoryRow.Message("older", "Анна", "Первое", "09:01", false, authorId = "anna")
        val latest = older.copy(id = "latest", body = "Второе",
            reactions = listOf(ChatReactionUi("thumb", "👍", 1u, true)))
        val own = ChatHistoryRow.Message("sent", null, "Готово", "09:02", true, ChatMessageDelivery.Confirmed)
        val quickReactions = chatDefaultQuickReactions()
        assertEquals(listOf("heart", "thumbs_up", "joy", "open_mouth"), quickReactions.take(4).map { it.emoji })
        assertEquals(true, chatQuickReactions().size > quickReactions.size)
        var request: Pair<String, String>? = null
        compose.setContent {
            WorkspaceShell(shell, onSectionSelected = {}) {
                ChatConversationScreen(
                    ChatConversationState("Команда", null, ChatCatalogStatus.Ready,
                        listOf(own, latest, older), "", false),
                    onBack = {}, onDraftChanged = {}, onSend = {}, onRetry = {},
                    actions = mapOf("latest" to setOf(ChatMessageAction.React)),
                    onMessageAction = { _, _ -> },
                    quickReactions = quickReactions,
                    onReaction = { id, reaction -> request = id to reaction },
                )
            }
        }
        compose.onAllNodesWithText("Анна").assertCountEquals(1)
        compose.onNodeWithTag("chatDeliveryConfirmed-sent").assertIsDisplayed()
        compose.onNodeWithTag("chatReaction-latest-thumb").assertIsOn().performClick()
        compose.runOnIdle { assertEquals("latest" to "thumb", request) }
        compose.onNodeWithTag("chatMessage-latest").performClick()
        compose.onNodeWithTag("chatQuickReaction-heart").assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals("latest" to "heart", request) }
    }

    @Test
    fun datesKeepHistoryOrderAndUniqueKeysAcrossRepeatedCalendarDays() {
        val day = LocalDate.of(2026, 12, 24)
        val older = day.minusDays(1)
        val row = ChatHistoryRow.Message("m", null, "Текст", null, false)
        val result = chatRowsWithDates(listOf(
            null to row.copy(id = "queued"),
            day to row.copy(id = "new"),
            day to row.copy(id = "same"),
            older to row.copy(id = "older"),
            day to row.copy(id = "late"),
        ), DateTimeFormatter.ISO_LOCAL_DATE)

        assertEquals(listOf(
            "message:queued", "message:new", "message:same", "date:same",
            "message:older", "date:older", "message:late", "date:late",
        ), result.map { it.key })
    }

    private val shell = WorkspaceShellState(
        WorkspacePresentation("chat-presentation", 1UL, 1),
        WorkspaceSection.Chat, setOf(WorkspaceSection.Chat), showBottomBar = false,
    )
}
