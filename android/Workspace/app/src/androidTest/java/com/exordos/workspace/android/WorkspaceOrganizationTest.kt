package com.exordos.workspace.android

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextClearance
import androidx.compose.ui.test.performTextInput
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class WorkspaceOrganizationTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun displaysConfirmedOrganizationAndClearsItWhenAddressChanges() {
        val response = CompletableDeferred<OrganizationCheck>()
        compose.setContent { WorkspaceApp { response.await() } }

        submit("demo.example")
        compose.onNodeWithTag("organizationChecking").assertIsDisplayed()

        response.complete(OrganizationCheck.Confirmed("https://demo.example", "Demo Workspace"))
        compose.onNodeWithTag("organizationResult").assertIsDisplayed().assertTextEquals("Demo Workspace")
        compose.onNodeWithTag("organizationOrigin").assertTextEquals("https://demo.example")
        compose.onNodeWithTag("organizationChecking").assertDoesNotExist()
        compose.onNodeWithTag("organizationError").assertDoesNotExist()

        compose.onNodeWithTag("organizationAddress").performTextClearance()
        compose.onNodeWithTag("organizationResult").assertDoesNotExist()
    }

    @Test
    fun displaysLocalizedFailuresAndCanRetry() {
        val responses = ArrayDeque(
            listOf(
                OrganizationCheck.Failure.InvalidAddress,
                OrganizationCheck.Failure.InvalidConfiguration,
                OrganizationCheck.Failure.Unavailable,
                OrganizationCheck.Confirmed("https://demo.example", "Demo Workspace"),
            )
        )
        compose.setContent { WorkspaceApp { responses.removeFirst() } }

        submit("http://demo.example")
        assertError(R.string.organization_invalid_address)
        compose.onNodeWithTag("organizationAddress").performTextClearance()
        submit("demo.example")
        assertError(R.string.organization_invalid_configuration)
        compose.onNodeWithTag("organizationSubmit").performClick()
        assertError(R.string.organization_unavailable)
        compose.onNodeWithTag("organizationSubmit").performClick()
        compose.onNodeWithTag("organizationResult").assertTextEquals("Demo Workspace")
        compose.onNodeWithTag("organizationError").assertDoesNotExist()
    }

    @Test
    fun canceledAttemptCannotReplaceTheNextResult() {
        val firstAnswer = CompletableDeferred<OrganizationCheck>()
        val firstResumed = CompletableDeferred<Unit>()
        var attempts = 0
        compose.setContent {
            WorkspaceApp {
                if (attempts++ == 0) {
                    withContext(NonCancellable) {
                        firstAnswer.await().also { firstResumed.complete(Unit) }
                    }
                } else {
                    OrganizationCheck.Confirmed("https://demo.example", "New result")
                }
            }
        }

        submit("demo.example")
        compose.onNodeWithTag("organizationChecking").assertIsDisplayed()
        compose.onNodeWithTag("organizationSubmit").performClick()
        compose.onNodeWithTag("organizationResult").assertTextEquals("New result")

        firstAnswer.complete(OrganizationCheck.Confirmed("https://demo.example", "Old result"))
        compose.waitUntil(5_000) { firstResumed.isCompleted }
        compose.onNodeWithTag("organizationResult").assertTextEquals("New result")
    }

    @Test
    fun leavingTheScreenCancelsAnInFlightCheck() {
        val finishing = CompletableDeferred<Unit>()
        val response = CompletableDeferred<OrganizationCheck>()
        var showOrganization by mutableStateOf(true)
        compose.setContent {
            if (showOrganization) {
                WorkspaceApp {
                    try {
                        response.await()
                    } finally {
                        finishing.complete(Unit)
                    }
                }
            }
        }

        submit("demo.example")
        compose.onNodeWithTag("organizationChecking").assertIsDisplayed()
        compose.runOnIdle { showOrganization = false }
        compose.waitUntil(5_000) { finishing.isCompleted }
        compose.onNodeWithTag("organizationResult").assertDoesNotExist()
    }

    private fun submit(address: String) {
        compose.onNodeWithTag("organizationAddress").performTextInput(address)
        compose.onNodeWithTag("organizationSubmit").performClick()
    }

    private fun assertError(resourceId: Int) {
        val expected = InstrumentationRegistry.getInstrumentation().targetContext.getString(resourceId)
        compose.onNodeWithTag("organizationError").assertIsDisplayed().assertTextEquals(expected)
        compose.onNodeWithTag("organizationResult").assertDoesNotExist()
    }
}
