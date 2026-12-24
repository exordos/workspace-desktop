package com.exordos.workspace.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import com.exordos.workspace.android.chat.ChatHistoryRow
import com.exordos.workspace.android.chat.ProtectedChatClosure
import com.exordos.workspace.android.chat.ProtectedChatExposure
import com.exordos.workspace.android.chat.ProtectedChatScreen
import com.exordos.workspace.android.chat.ProtectedChatViewState
import com.exordos.workspace.android.chat.ProtectedComposerAvailability
import com.exordos.workspace.android.chat.ProtectedSendDisposition
import com.exordos.workspace.android.chat.disposition
import com.exordos.workspace.android.chat.protectedMessageText
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.ProtectedMessageState
import uniffi.workspace_android.ProtectedChatSendException

class WorkspaceProtectedChatTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun protectedViewDropsHistoryAndEditorWhenTheCurrentAccessEnds() {
        val exampleText = "Local UI fixture"
        var retries = 0
        var state by mutableStateOf<ProtectedChatViewState>(
            ProtectedChatViewState.Open(
                listOf(ChatHistoryRow.Message("fixture", null, exampleText, null, false)),
                ProtectedComposerAvailability.Available, "", false,
            ),
        )
        compose.setContent {
            MediaFixture {
                ProtectedChatScreen("Protected conversation", state, onBack = {}, onRetry = { retries++ })
            }
        }
        compose.onNodeWithText(exampleText).assertIsDisplayed()
        compose.onNodeWithTag("chatComposer").assertIsDisplayed()
        compose.captureNextFixture("chatConversation", "and-protected-ui-visible")
        compose.runOnIdle { state = ProtectedChatViewState.Closed(ProtectedChatClosure.AccessLost) }
        compose.onNodeWithTag("protectedChatClosed").assertIsDisplayed()
        compose.onNodeWithText(exampleText).assertDoesNotExist()
        compose.onNodeWithTag("chatComposer").assertDoesNotExist()
        compose.onNodeWithTag("protectedChatRetry").performClick()
        compose.runOnIdle { assertEquals(1, retries) }
    }

    @Test
    fun lockedAndUnavailableRowsKeepTheirBodyOutOfTheViewModel() {
        assertEquals("Locked", protectedMessageText(ProtectedMessageState.LOCKED, "Hidden", "Locked", "Unavailable"))
        assertEquals("Unavailable", protectedMessageText(ProtectedMessageState.UNAVAILABLE, "Hidden", "Locked", "Unavailable"))
        assertEquals("Visible", protectedMessageText(ProtectedMessageState.VISIBLE, "Visible", "Locked", "Unavailable"))
    }

    @Test
    fun lockedViewRequestsTheKeyOnlyAfterAnExplicitAction() {
        val older = "Earlier accessible message"
        var requests by mutableStateOf(0)
        compose.setContent {
            MediaFixture {
                ProtectedChatScreen(
                    "Protected conversation",
                    ProtectedChatViewState.Open(
                        listOf(ChatHistoryRow.Message("old", null, older, null, false)),
                        ProtectedComposerAvailability.Locked, "", false,
                    ),
                    onBack = {},
                    onRequestKey = if (requests == 0) ({ requests++ }) else null,
                    keyRequestStatus = if (requests > 0) R.string.protected_chat_request_waiting else null,
                )
            }
        }
        compose.onNodeWithTag("chatComposer").assertDoesNotExist()
        compose.onNodeWithText(older).assertIsDisplayed()
        compose.captureNextFixture("chatConversation", "and-protected-ui-locked")
        compose.runOnIdle { assertEquals(0, requests) }
        compose.onNodeWithTag("protectedChatRequestKey").performClick()
        compose.onNodeWithTag("protectedChatRequestKey").assertDoesNotExist()
        compose.onNodeWithText(older).assertIsDisplayed()
        compose.runOnIdle { assertEquals(1, requests) }
    }

    @Test
    fun previousExposureIsAlreadyClosedWhenNativeRevocationBegins() {
        lateinit var exposure: ProtectedChatExposure
        var revocations = 0
        exposure = ProtectedChatExposure {
            assertFalse(exposure.active)
            revocations++
        }
        exposure.stop()
        exposure.stop()
        assertEquals(1, revocations)
    }

    @Test
    fun missingCurrentKeyKeepsHistoryUnderASeparateComposerState() {
        assertEquals(ProtectedSendDisposition.NeedsKey, ProtectedChatSendException.MissingCurrentKey().disposition())
        assertEquals(ProtectedSendDisposition.AccessLost, ProtectedChatSendException.StaleSession().disposition())
    }
}
