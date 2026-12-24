package com.exordos.workspace.android

import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.chat.ChatCatalogFolder
import com.exordos.workspace.android.chat.ChatCatalogRow
import com.exordos.workspace.android.chat.ChatCatalogScreen
import com.exordos.workspace.android.chat.ChatCatalogState
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatCatalogTarget
import com.exordos.workspace.android.shell.WorkspaceAppearance
import com.exordos.workspace.android.shell.WorkspaceAppearanceScreen
import com.exordos.workspace.android.shell.WorkspaceAppearanceStore
import com.exordos.workspace.android.shell.LocalWorkspaceAppearance
import com.exordos.workspace.android.shell.WorkspacePalette
import com.exordos.workspace.android.shell.WorkspacePresentation
import com.exordos.workspace.android.shell.WorkspaceSection
import com.exordos.workspace.android.shell.WorkspaceShell
import com.exordos.workspace.android.shell.WorkspaceShellState
import java.util.UUID
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class WorkspaceAppearanceTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun updatesAndReopensOnlyTheSelectedAccountsAppearance() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val first = UUID.randomUUID().toString()
        val second = UUID.randomUUID().toString()
        val store = WorkspaceAppearanceStore(context)
        var appearance by mutableStateOf(store.read(first))
        var returned = false
        var accent = Color.Unspecified
        compose.setContent {
            CompositionLocalProvider(LocalWorkspaceAppearance provides appearance) {
                WorkspaceShell(
                    WorkspaceShellState(WorkspacePresentation(first, 1uL, 1),
                        WorkspaceSection.Profile, setOf(WorkspaceSection.Profile)),
                    onSectionSelected = {},
                ) {
                    val primary = MaterialTheme.colorScheme.primary
                    SideEffect { accent = primary }
                    WorkspaceAppearanceScreen(appearance, {
                        store.write(first, it)
                        appearance = it
                    }, onBack = { returned = true })
                }
            }
        }
        compose.onNodeWithTag("workspacePalette-Cold").performClick().assertIsSelected()
        compose.captureNextFixture("workspaceAppearance", "and-workspace-appearance")
        compose.onNodeWithTag("workspaceOrder-true").performScrollTo().performClick().assertIsSelected()
        compose.onNodeWithTag("workspaceFolders-true").performScrollTo().performClick().assertIsSelected()
        compose.onNodeWithTag("workspaceDensity-true").performScrollTo().performClick().assertIsSelected()
        compose.runOnIdle {
            val reopened = WorkspaceAppearanceStore(context)
            assertEquals(WorkspaceAppearance(WorkspacePalette.Cold, true, true, true), reopened.read(first))
            assertEquals(WorkspaceAppearance(), reopened.read(second))
            assertEquals(WorkspacePalette.Cold.foreground, accent)
        }
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.runOnIdle { assertTrue(returned) }
    }

    @Test
    fun folderPanelAndDensityChangeWithoutLosingTheCurrentFolder() {
        var options by mutableStateOf(WorkspaceAppearance())
        var selected by mutableStateOf<String?>(null)
        val folders = listOf(ChatCatalogFolder(null, "All"), ChatCatalogFolder("team", "Team", 2))
        val rows = listOf(ChatCatalogRow(ChatCatalogTarget.Channel("channel"), "Release"))
        compose.setContent {
            MaterialTheme {
                ChatCatalogScreen(
                    ChatCatalogState("", folders, selected, ChatCatalogStatus.Ready, rows,
                        options.verticalFolders, options.compactRows),
                    onQueryChanged = {}, onFolderSelected = { selected = it }, onOpen = {},
                    onCreate = null, onRetry = {},
                )
            }
        }
        val row = compose.onNodeWithTag("chatRow-channel:channel")
        val standardHeight = row.fetchSemanticsNode().boundsInRoot.height
        compose.onNodeWithTag("chatFolderStrip").assertIsDisplayed()
        compose.onNodeWithTag("chatFolder-team").performClick().assertIsSelected()
        compose.runOnIdle { options = options.copy(verticalFolders = true, compactRows = true) }
        compose.onNodeWithTag("chatFolderStrip").assertDoesNotExist()
        compose.onNodeWithTag("chatFolderPanel").assertIsDisplayed()
        compose.onNodeWithTag("chatFolder-team").assertIsSelected()
        assertTrue(row.fetchSemanticsNode().boundsInRoot.height < standardHeight)
    }
}
