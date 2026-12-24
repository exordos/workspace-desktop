package com.exordos.workspace.android

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextClearance
import androidx.compose.ui.test.performTextInput
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class WorkspaceOrganizationTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    @Test
    fun showsNormalizedOriginAndRejectsAnHttpAddress() {
        val address = compose.onNodeWithTag("organizationAddress")
        val submit = compose.onNodeWithTag("organizationSubmit")
        val result = compose.onNodeWithTag("organizationResult")
        val error = compose.onNodeWithTag("organizationError")

        address.performTextInput("demo.example")
        submit.performClick()
        result.assertIsDisplayed().assertTextEquals("https://demo.example")
        error.assertDoesNotExist()

        address.performTextClearance()
        result.assertDoesNotExist()
        address.performTextInput("http://demo.example")
        submit.performClick()
        error.assertIsDisplayed().assertTextEquals(compose.activity.getString(R.string.organization_invalid_address))
        result.assertDoesNotExist()
    }
}
