package com.exordos.workspace.android.auth

import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.exordos.workspace.android.R
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.OwnProfileDetails
import uniffi.workspace_android.OwnProfilePresence

@RunWith(AndroidJUnit4::class)
class WorkspaceAuthScreensTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun credentialsRequireBothFields() {
        var receivedLogin: String? = null
        var passwordLength = 0
        compose.setContent {
            WorkspaceCredentialsScreen(
                organizationName = "Demo Workspace",
                origin = "https://demo.example",
                initialLogin = "",
                busy = false,
                error = null,
                onSubmit = { login, password ->
                    receivedLogin = login
                    passwordLength = password.length
                },
                onBack = {},
            )
        }

        compose.onNodeWithTag("authSubmit").assertIsNotEnabled()
        compose.onNodeWithTag("authLogin").performTextInput("user@example.test")
        compose.onNodeWithTag("authPassword").performTextInput("fixture-password")
        compose.onNodeWithTag("authSubmit").performClick()
        compose.runOnIdle {
            assertEquals("user@example.test", receivedLogin)
            assertEquals(16, passwordLength)
        }
    }

    @Test
    fun otpAndProjectEmitTheirOwnValues() {
        var code by mutableStateOf<String?>(null)
        var project: String? = null
        compose.setContent {
            if (code == null) {
                WorkspaceOtpScreen(
                    busy = false,
                    error = null,
                    onSubmit = { code = it },
                    onBack = {},
                )
            } else {
                WorkspaceProjectsScreen(
                    projects = listOf(AuthProject("p1", "Research"), AuthProject("p2", "Support")),
                    busy = false,
                    error = null,
                    onSelect = { project = it },
                    onBack = {},
                )
            }
        }

        compose.onNodeWithTag("authOtpSubmit").assertIsNotEnabled()
        compose.onNodeWithTag("authOtp").performTextInput("123456")
        compose.onNodeWithTag("authOtpSubmit").performClick()
        compose.runOnIdle { assertEquals("123456", code) }
        compose.onNodeWithTag("authProject-p2").performClick()
        compose.runOnIdle { assertEquals("p2", project) }
    }

    @Test
    fun switchesOneAccountAndSignsOutAnotherByIdentifier() {
        var selected: Pair<String, ULong>? = null
        var signedOut: Pair<String, ULong>? = null
        compose.setContent {
            MaterialTheme {
                WorkspaceAccountSettings(
                    accounts = listOf(
                        WorkspaceAccountRow("a", 1uL, "Person A", "https://a.example", true, R.string.auth_account_current, null),
                        WorkspaceAccountRow("b", 2uL, "Person B", "https://b.example", false, R.string.auth_account_active, R.string.auth_account_select),
                    ),
                    busy = false,
                    error = null,
                    onAccountClicked = { id, generation -> selected = id to generation },
                    onAdd = {},
                    onLogout = { id, generation -> signedOut = id to generation },
                )
            }
        }

        compose.onNodeWithTag("authAccount-b").performClick()
        compose.onNodeWithTag("authLogout").performClick()
        compose.runOnIdle {
            assertEquals("b" to 2uL, selected)
            assertEquals("a" to 1uL, signedOut)
        }
    }

    @Test
    fun presenceRefreshPreservesDraftAndUpdatesOnlyTheChangedBaseline() {
        val profile = Any()
        val owner = Any()
        var details by mutableStateOf(OwnProfileDetails("Demo", null, "Confirmed", "🟦", OwnProfilePresence.ACTIVE))
        lateinit var text: WorkspaceStatusField
        lateinit var emoji: WorkspaceStatusField
        compose.setContent {
            text = rememberWorkspaceStatusField(profile, owner, 1uL, details.statusText)
            emoji = rememberWorkspaceStatusField(profile, owner, 1uL, details.statusEmoji)
        }

        compose.runOnIdle {
            text.value = "Unsaved"
            emoji.value = "🟩"
            details = details.copy(presence = OwnProfilePresence.IDLE)
        }
        compose.runOnIdle {
            assertEquals("Unsaved", text.value)
            assertEquals("🟩", emoji.value)
            details = details.copy(statusText = "Updated on server")
        }
        compose.runOnIdle {
            assertEquals("Unsaved", text.value)
            assertEquals(true, text.changed)
            text.value = "Updated on server"
            assertEquals(false, text.changed)
            assertEquals("🟩", emoji.value)
        }
    }
}
