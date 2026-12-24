package com.exordos.workspace.android

import android.graphics.Bitmap
import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.lifecycle.SavedStateHandle
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.mail.MailMessageContent
import com.exordos.workspace.android.mail.WorkspaceMailAttachmentRow
import com.exordos.workspace.android.mail.WorkspaceMailMessage
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceFeatureColorScheme
import com.exordos.workspace.android.shell.WorkspaceDocumentExportHost
import com.exordos.workspace.android.shell.copyWorkspaceInput
import com.exordos.workspace.android.shell.copyWorkspaceOutput
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.WorkspaceAttachmentInfo

class WorkspaceDocumentsTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun stagesOnlyBoundedChunksAndKeepsTheLastPartialChunk() = runBlocking {
        val source = ByteArray(150_000) { (it % 59).toByte() }
        val received = ByteArrayOutputStream()
        val sizes = mutableListOf<Int>()
        copyWorkspaceInput(ByteArrayInputStream(source)) { chunk ->
            sizes += chunk.size
            received.write(chunk)
        }
        assertEquals(listOf(65_536, 65_536, 18_928), sizes)
        assertArrayEquals(source, received.toByteArray())
    }

    @Test
    fun stopsBeforeReadingOrWritingFurtherChunksAfterCancellation() = runBlocking {
        var invoked = 0
        val output = ByteArrayOutputStream()
        val transfer = launch {
            try {
                copyWorkspaceOutput(output) { limit ->
                    assertEquals(65_536u, limit)
                    invoked++
                    cancel()
                    byteArrayOf(1, 2, 3)
                }
            } catch (_: CancellationException) {
                // Отменённая передача больше не обращается к источнику или назначению.
            }
        }
        transfer.join()
        assertTrue(transfer.isCancelled)
        assertEquals(1, invoked)
        assertEquals(0, output.size())
    }

    @Test
    fun dropsAChunkThatReturnsAfterTheRouteChanges() = runBlocking {
        val output = ByteArrayOutputStream()
        var current = true
        val result = runCatching {
            copyWorkspaceOutput(output, isCurrent = { current }) {
                current = false
                byteArrayOf(1, 2, 3)
            }
        }
        assertTrue(result.exceptionOrNull() is CancellationException)
        assertEquals(0, output.size())
    }

    @Test
    fun offersSaveOnlyAfterExplicitActionAndLeavesReadOnlyAttachmentWithoutRemove() {
        var saves = 0
        compose.setContent {
            MediaFixture {
                WorkspaceMailMessage(
                    MailMessageContent("Материалы к встрече", "Мария Соколова", "Сегодня, 10:00",
                        "Отправляю программу встречи и рабочую таблицу."),
                    onBack = {},
                    attachments = {
                        WorkspaceMailAttachmentRow(
                            WorkspaceAttachmentInfo("fixture", "program.pdf", "application/pdf", 129_156uL),
                            enabled = true, onSave = { saves++ },
                        )
                        WorkspaceMailAttachmentRow(
                            WorkspaceAttachmentInfo("sheet", "agenda.xlsx", "application/octet-stream", 33_780uL),
                            enabled = true, onSave = { saves++ },
                        )
                    },
                )
            }
        }
        compose.runOnIdle { assertEquals(0, saves) }
        compose.captureMediaFixture("workspaceMailMessage", "and-media-mail-attachments")
        compose.onNodeWithTag("mailRemoveAttachment-fixture").assertDoesNotExist()
        compose.onNodeWithTag("mailSaveAttachment-fixture").performClick()
        compose.runOnIdle { assertEquals(1, saves) }
    }

    @Test
    fun neverClaimsAnUnrequestedOrUnverifiedUriForCleanup() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val host = WorkspaceDocumentExportHost(SavedStateHandle())
        val existing = Uri.parse("content://com.android.externalstorage.documents/document/primary%3Aexisting.txt")
        assertNull(host.receive(context, accepted = true, uri = existing))

        val client = Any()
        var delivered = false
        assertTrue(host.request(client) { delivered = true; true })
        host.detach(client)
        assertNull(host.receive(context, accepted = false, uri = existing))
        assertFalse(delivered)

        assertTrue(host.request(Any()) { false })
        assertNull(host.receive(context, accepted = true, uri = Uri.parse("content://settings/existing")))
    }
}

@Composable
internal fun MediaFixture(content: @Composable () -> Unit) {
    MaterialTheme(WorkspaceFeatureColorScheme) {
        Box(Modifier.fillMaxSize().background(WorkspaceBackground)) { content() }
    }
}

internal fun ComposeTestRule.captureMediaFixture(tag: String, name: String) {
    if (InstrumentationRegistry.getArguments().getString("captureWorkspaceMedia") != "true") return
    waitForIdle()
    val context = InstrumentationRegistry.getInstrumentation().targetContext
    val directory = requireNotNull(context.getExternalFilesDir(null))
    val image = onNodeWithTag(tag).captureToImage().asAndroidBitmap()
    try {
        File(directory, "$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
    } finally {
        image.recycle()
    }
}
