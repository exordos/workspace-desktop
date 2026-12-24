package com.exordos.workspace.android

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import com.exordos.workspace.android.shell.ConnectedWorkspaceAttachmentPreview
import com.exordos.workspace.android.shell.WorkspaceFeatureColorScheme
import com.exordos.workspace.android.shell.WorkspacePreviewAccess
import com.exordos.workspace.android.shell.WorkspacePreviewBody
import com.exordos.workspace.android.shell.WorkspaceUnsupportedPreview
import com.exordos.workspace.android.shell.canPreviewWorkspaceAttachment
import com.exordos.workspace.android.shell.readWorkspacePreviewBody
import java.io.ByteArrayOutputStream
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.WorkspaceAttachmentInfo

class WorkspaceAttachmentPreviewTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun showsTextAndClearsItWhenNativePermitIsRevokedAfterBytesAreReleased() {
        val content = "План спринта\nВстреча в пятницу"
        val source = PreviewSource("text/plain", content.encodeToByteArray(), "notes.txt")
        var closed = false
        compose.setContent {
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                ConnectedWorkspaceAttachmentPreview(source.info(), { true }, { source }, { closed = true })
            }
        }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("workspacePreviewText").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("workspacePreviewText").assertIsDisplayed()
        compose.onNodeWithText(content).assertIsDisplayed()
        compose.captureNextFixture("workspaceAttachmentPreview", "and-preview-text")
        compose.waitUntil(5_000) { source.bytesReleased.isCompleted }
        compose.runOnIdle { source.invalidated.complete(Unit) }
        compose.onNodeWithText(content).assertDoesNotExist()
        compose.waitUntil(5_000) { source.closed.isCompleted }
        compose.runOnIdle { assertTrue(closed) }
    }

    @Test
    fun showsOnlyDecodedRasterFromAnExplicitPreview() {
        val bitmap = Bitmap.createBitmap(200, 120, Bitmap.Config.ARGB_8888)
        bitmap.eraseColor(android.graphics.Color.rgb(28, 120, 166))
        val buffer = ByteArrayOutputStream()
        bitmap.compress(Bitmap.CompressFormat.PNG, 100, buffer)
        bitmap.recycle()
        val source = PreviewSource("image/png", buffer.toByteArray(), "chart.png")
        compose.setContent {
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                ConnectedWorkspaceAttachmentPreview(source.info(), { true }, { source }, {})
            }
        }
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("workspacePreviewImage").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("workspacePreviewImage").assertIsDisplayed()
        compose.captureNextFixture("workspaceAttachmentPreview", "and-preview-raster")
    }

    @Test
    fun dismissCancelsTheOutstandingNativeOpen() {
        val source = PreviewSource("text/plain", "fixture".encodeToByteArray(), "notes.txt")
        val started = CompletableDeferred<Unit>()
        val cancelled = CompletableDeferred<Unit>()
        compose.setContent {
            ConnectedWorkspaceAttachmentPreview(source.info(), { true }, {
                started.complete(Unit)
                try {
                    awaitCancellation()
                } finally {
                    cancelled.complete(Unit)
                }
            }, {})
        }
        compose.waitUntil(5_000) { started.isCompleted }
        compose.onNodeWithTag("workspacePreviewClose").performClick()
        compose.waitUntil(5_000) { cancelled.isCompleted }
        compose.onNodeWithTag("workspaceAttachmentPreview").assertDoesNotExist()
        assertEquals(0, source.closeCount.get())
    }

    @Test
    fun dismissClosesAHandleDeliveredAtTheCancellationBoundaryExactlyOnce() {
        val source = PreviewSource("text/plain", "fixture".encodeToByteArray(), "notes.txt")
        val started = CompletableDeferred<Unit>()
        compose.setContent {
            ConnectedWorkspaceAttachmentPreview(source.info(), { true }, {
                started.complete(Unit)
                try {
                    awaitCancellation()
                } catch (_: CancellationException) {
                    source
                }
            }, {})
        }
        compose.waitUntil(5_000) { started.isCompleted }
        compose.onNodeWithTag("workspacePreviewClose").performClick()
        compose.waitUntil(5_000) { source.closed.isCompleted }
        compose.onNodeWithTag("workspacePreviewText").assertDoesNotExist()
        assertEquals(1, source.closeCount.get())
        assertEquals(0, source.readCount.get())
    }

    @Test
    fun rejectsInvalidUtf8WrongMagicAndOversizedDeclaredContent() = runBlocking {
        val oversize = WorkspaceAttachmentInfo("large", "a.txt", "text/plain", 262_145uL)
        assertFalse(canPreviewWorkspaceAttachment(oversize))
        assertFalse(canPreviewWorkspaceAttachment(WorkspaceAttachmentInfo("binary", "a.png", "application/pdf", 600uL)))
        for ((mime, bytes) in listOf(
            "text/plain" to byteArrayOf(0xc0.toByte(), 0xaf.toByte()),
            "image/png" to "%PDF-1.6".encodeToByteArray(),
        )) {
            val source = PreviewSource(mime, bytes, "test")
            val result = runCatching { readWorkspacePreviewBody(source.info(), source::readChunk) }
            assertTrue(result.exceptionOrNull() is WorkspaceUnsupportedPreview)
        }
        val valid = PreviewSource("text/csv", "one,two".encodeToByteArray(), "a.csv")
        assertEquals(WorkspacePreviewBody.Text("one,two"), readWorkspacePreviewBody(valid.info(), valid::readChunk))
    }

    @Test
    fun rejectsAnOversizedRasterFromItsDimensionsBeforeShowingIt() = runBlocking {
        val bitmap = Bitmap.createBitmap(8193, 1, Bitmap.Config.ARGB_8888)
        val output = ByteArrayOutputStream()
        bitmap.compress(Bitmap.CompressFormat.PNG, 100, output)
        bitmap.recycle()
        val source = PreviewSource("image/png", output.toByteArray(), "wide.png")
        val result = runCatching { readWorkspacePreviewBody(source.info(), source::readChunk) }
        assertTrue(result.exceptionOrNull() is WorkspaceUnsupportedPreview)
    }

    private class PreviewSource(mime: String, private val bytes: ByteArray, name: String) : WorkspacePreviewAccess {
        private val info = WorkspaceAttachmentInfo("file", name, mime, bytes.size.toULong())
        val bytesReleased = CompletableDeferred<Unit>()
        val invalidated = CompletableDeferred<Unit>()
        val closed = CompletableDeferred<Unit>()
        val closeCount = AtomicInteger()
        val readCount = AtomicInteger()
        private var position = 0

        override fun info() = info
        override fun readChunk(limit: UInt): ByteArray {
            readCount.incrementAndGet()
            val end = minOf(bytes.size, position + limit.toInt())
            return bytes.copyOfRange(position, end).also { position = end }
        }
        override fun releaseBytes() { bytesReleased.complete(Unit) }
        override suspend fun awaitInvalidated() = invalidated.await()
        override fun stop() { invalidated.complete(Unit) }
        override fun close() {
            closeCount.incrementAndGet()
            closed.complete(Unit)
        }
    }
}
