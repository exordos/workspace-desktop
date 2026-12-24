package com.exordos.workspace.android.auth

import android.graphics.BitmapFactory
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.MediaFixture
import com.exordos.workspace.android.captureNextFixture
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.SectionReadException

class WorkspaceProfileAvatarTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun profilePhotoCanBeReplacedByTheCurrentAccountsInitials() {
        val bitmap = InstrumentationRegistry.getInstrumentation().context.assets.open("topic-drawer/meadow.png").use {
            BitmapFactory.decodeStream(it).asImageBitmap()
        }
        var identity by mutableStateOf(WorkspaceProfileDisplay("Morgan Adams", "morgan@example.test", avatar = bitmap))
        compose.setContent { MediaFixture {
            WorkspaceAccountSettings(
                accounts = emptyList(),
                busy = false,
                error = null,
                onAccountClicked = { _, _ -> },
                onAdd = {},
                onLogout = { _, _ -> },
                identity = identity,
            )
        } }
        compose.onNodeWithTag("authProfileAvatar").assertIsDisplayed()
        compose.captureNextFixture("authAccountSettings", "and-next-own-avatar")
        compose.runOnIdle { identity = WorkspaceProfileDisplay("Robin Carr", null) }
        compose.onNodeWithTag("authProfileAvatar").assertDoesNotExist()
        compose.onNodeWithText("RC").assertIsDisplayed()
    }

    @Test
    fun previewAcceptsAConfirmedFormatAndRejectsRenamedText() = runBlocking {
        val assets = InstrumentationRegistry.getInstrumentation().context.assets
        val png = assets.open("topic-drawer/meadow.png").use { it.readBytes() }
        assertNotNull(prepareOwnAvatarPreview(png))
        try {
            prepareOwnAvatarPreview("not an image".encodeToByteArray())
            fail("Invalid picture reached confirmation")
        } catch (_: SectionWriteException.InvalidInput) {
            // Проверку до предпросмотра выполняет тот же валидатор Core.
        }
        Unit
    }

    @Test
    fun uncertainPhotoOnlyRetriesVerificationAndUnblocksAfterAStrictRead() = runBlocking {
        val mutation = WorkspaceOwnAvatarMutation()
        var writes = 0
        var reads = 0
        mutation.apply(this, write = {
            writes++
            throw SectionWriteException.UnknownOutcome()
        }, read = {
            reads++
            throw SectionReadException.Unavailable()
        })
        assertTrue(mutation.needsVerification)
        assertFalse(mutation.busy)
        mutation.apply(this, write = { error("Repeated profile photo write") }, read = { null })
        val verification = CompletableDeferred<ByteArray?>()
        mutation.retry(this) {
            reads++
            verification.await()
        }
        assertTrue(mutation.busy)
        assertTrue(mutation.needsVerification)
        verification.complete(null)
        yield()
        assertEquals(1, writes)
        assertEquals(2, reads)
        assertFalse(mutation.busy)
        assertFalse(mutation.needsVerification)
        assertEquals(WorkspaceOwnAvatarPhoto(false, null), mutation.confirmed)
    }
}
