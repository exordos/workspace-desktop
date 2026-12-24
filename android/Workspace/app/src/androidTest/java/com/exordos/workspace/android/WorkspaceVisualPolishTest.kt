package com.exordos.workspace.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatConversationScreen
import com.exordos.workspace.android.chat.ChatConversationState
import com.exordos.workspace.android.chat.ChatHistoryRow
import com.exordos.workspace.android.mail.MailInboxState
import com.exordos.workspace.android.mail.MailMessageGroup
import com.exordos.workspace.android.mail.MailMessageRow
import com.exordos.workspace.android.mail.WorkspaceMailInbox
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class WorkspaceVisualPolishTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun historyKeepsTheTopicBelowTheLeadingTitle() {
        compose.setContent {
            MediaFixture {
                ChatConversationScreen(
                    state = ChatConversationState(
                        "Команда продукта", "Синхронизация", ChatCatalogStatus.Ready,
                        newestFirst = listOf(
                            ChatHistoryRow.Message("reply", null, "Проверю сборку перед встречей.", "10:43", true),
                            ChatHistoryRow.Message("first", "Анна Волкова", "Следующая сборка готова.", "10:40", false),
                        ),
                        draft = "", canSend = false, topicColor = Color(0xFFFFCC00),
                    ),
                    onBack = {}, onDraftChanged = {}, onSend = {}, onRetry = {},
                )
            }
        }
        val header = compose.onNodeWithTag("chatConversationHeading").fetchSemanticsNode().boundsInRoot
        val title = compose.onNodeWithTag("chatConversationTitle").fetchSemanticsNode().boundsInRoot
        val topic = compose.onNodeWithTag("chatConversationTopic").fetchSemanticsNode().boundsInRoot
        assertTrue(title.top < topic.top)
        assertTrue(title.left < header.left + header.width / 4)
        assertTrue(topic.left >= title.left)
        compose.captureNextFixture("chatConversation", "and-next-visual-chat-history")
    }

    @Test
    fun inboxShowsSearchOnRequestAndClearsItWhenClosed() {
        var query by mutableStateOf("")
        val inbox = MailInboxState.Ready(listOf(MailMessageGroup("current", "Сегодня", listOf(
            MailMessageRow("first", "Анна Волкова", "План встречи", "Направляю повестку", "10:40", true),
            MailMessageRow("second", "Иван Орлов", "Правки к договору", "Уточнения к последней редакции", "09:08", false),
        ))))
        compose.setContent {
            MediaFixture {
                WorkspaceMailInbox(
                    inbox, query, false, emptySet(), onQueryChanged = { query = it }, onUnreadOnlyChanged = {},
                    onOpenFolders = {}, onCompose = {}, onOpenMessage = {}, onToggleSelected = {}, onRetry = {},
                )
            }
        }
        compose.onNodeWithTag("mailUnread").assertIsDisplayed()
        compose.onNodeWithTag("mailSearch").assertDoesNotExist()
        compose.captureNextFixture("workspaceMail", "and-next-visual-mail-inbox")
        compose.onNodeWithTag("mailSearchToggle").performClick()
        compose.onNodeWithTag("mailSearch").performTextInput("План")
        compose.runOnIdle { assertEquals("План", query) }
        compose.onNodeWithTag("mailSearchToggle").performClick()
        compose.onNodeWithTag("mailSearch").assertDoesNotExist()
        compose.runOnIdle { assertEquals("", query) }
    }
}
