package com.exordos.workspace.android.auth

import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.ProfileMediaCacheEstimate
import uniffi.workspace_android.ProfileMediaCacheResult

class WorkspaceMediaCacheTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun estimatesBeforeConfirmationAndShowsFreedAndPendingBytes() {
        var clears = 0
        compose.setContent {
            WorkspaceMediaCacheSettings(
                estimate = { ProfileMediaCacheEstimate(4096uL, 0uL) },
                clear = { clears++; ProfileMediaCacheResult(1024uL, 3072uL) },
            )
        }
        compose.onNodeWithTag("profileMediaCacheOpen").performClick()
        compose.onNodeWithTag("profileMediaCacheEstimate").assertExists()
        compose.onNodeWithTag("profileMediaCacheCancel").performClick()
        compose.runOnIdle { assertEquals(0, clears) }
        compose.onNodeWithTag("profileMediaCacheOpen").performClick()
        compose.onNodeWithTag("profileMediaCacheConfirm").performClick()
        compose.onNodeWithTag("profileMediaCacheResult").assertExists()
        compose.onNodeWithTag("profileMediaCachePending").assertExists()
        compose.runOnIdle { assertEquals(1, clears) }
    }

    @Test
    fun changingAccountDropsUnfinishedResultAndRequiresAnotherConfirmation() {
        val finish = CompletableDeferred<ProfileMediaCacheResult>()
        var owner by mutableStateOf("profile-A")
        val commands = mutableListOf<String>()
        compose.setContent {
            val current = owner
            key(current) {
                WorkspaceMediaCacheSettings(
                    estimate = { ProfileMediaCacheEstimate(2048uL, 0uL) },
                    clear = { commands += current; finish.await() },
                )
            }
        }
        compose.onNodeWithTag("profileMediaCacheOpen").performClick()
        compose.onNodeWithTag("profileMediaCacheConfirm").performClick()
        compose.runOnIdle {
            assertEquals(listOf("profile-A"), commands)
            owner = "profile-B"
        }
        finish.complete(ProfileMediaCacheResult(2048uL, 0uL))
        compose.onNodeWithTag("profileMediaCacheResult").assertDoesNotExist()
        compose.onNodeWithTag("profileMediaCacheOpen").performClick()
        compose.onNodeWithTag("profileMediaCacheEstimate").assertExists()
        compose.runOnIdle { assertEquals(listOf("profile-A"), commands) }
    }
}
