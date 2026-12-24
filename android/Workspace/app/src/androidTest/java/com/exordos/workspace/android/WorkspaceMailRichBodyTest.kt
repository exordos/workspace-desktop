package com.exordos.workspace.android

import android.graphics.Bitmap
import android.graphics.Typeface
import android.text.style.ImageSpan
import android.text.style.StyleSpan
import android.text.style.URLSpan
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.mail.MailRichPresentation
import com.exordos.workspace.android.mail.MailMessageContent
import com.exordos.workspace.android.mail.WorkspaceMailMessage
import com.exordos.workspace.android.mail.WorkspaceMailRichBody
import com.exordos.workspace.android.mail.followMailRichRevisions
import com.exordos.workspace.android.mail.formatMailRichText
import com.exordos.workspace.android.mail.prepareMailRichPresentation
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.workspace_android.MailInlineRaster
import uniffi.workspace_android.AttachmentException

class WorkspaceMailRichBodyTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun keepsParagraphFormattingAndOnlyTheApprovedInlineImage() {
        val resources = InstrumentationRegistry.getInstrumentation().targetContext.resources
        val bitmap = Bitmap.createBitmap(16, 8, Bitmap.Config.ARGB_8888)
        val content = MailRichPresentation(
            """<html><head><style>body{color:black}</style></head><body>
                <p><b>Release notes</b></p><p><a href="https://unused.example.test">Reference</a></p>
                <img src="workspace-image:7" alt="Approved"><img src="workspace-image:9" alt="Unavailable">
                <img src="https://unused.example.test/tracker.png" alt="Tracking marker"></body></html>""",
            mapOf(7u to bitmap),
        )
        val text = formatMailRichText(resources, content, width = 8)
        assertTrue(text.getSpans(0, text.length, StyleSpan::class.java).any { it.style == Typeface.BOLD })
        assertTrue(text.getSpans(0, text.length, URLSpan::class.java).isEmpty())
        val image = text.getSpans(0, text.length, ImageSpan::class.java).single()
        assertEquals("workspace-image:7", image.source)
        assertEquals(8, image.drawable.bounds.width())
        assertEquals(4, image.drawable.bounds.height())
        assertTrue(text.contains("Unavailable"))
        assertTrue(!text.contains("color:black"))
    }

    @Test
    fun tableAndRevokedRouteFallBackWithoutUsingUnrelatedImages() = runBlocking {
        val table = prepareMailRichPresentation("<table><td>One</td></table>", listOf(1u), { true }) {
            error("A table uses the existing text version")
        }
        assertNull(table)
        var current = true
        var reads = 0
        val revoked = prepareMailRichPresentation("<p>Test body</p>", listOf(1u, 2u), { current }) {
            reads++
            current = false
            MailInlineRaster("image/png", byteArrayOf())
        }
        assertNull(revoked)
        assertEquals(1, reads)
    }

    @Test
    fun declaredUnsupportedTypeCannotEnterTheRichRenderer() = runBlocking {
        val rejected = prepareMailRichPresentation("<p>Test body</p>", listOf(0u), { true }) {
            MailInlineRaster("image/svg+xml", """<svg xmlns="http://www.w3.org/2000/svg"/>""".encodeToByteArray())
        }
        assertNull(rejected)
    }

    @Test
    fun invalidatedPreparationRetriesOnlyTheNewLiveMailRevision() = runBlocking {
        var revision: ULong? = 1uL
        val seen = mutableListOf<ULong?>()
        var invalidations = 0
        followMailRichRevisions({ true }, { revision }, { invalidations++ }) {
            seen += revision
            if (revision == 1uL) {
                revision = 2uL
                throw AttachmentException.StaleSession()
            }
            revision = null
            true
        }
        assertEquals(listOf(1uL, 2uL), seen)
        assertEquals(2, invalidations)
        var sameRevisionAttempts = 0
        followMailRichRevisions({ true }, { 3uL }, {}) {
            sameRevisionAttempts++
            throw AttachmentException.StaleSession()
        }
        assertEquals(1, sameRevisionAttempts)
    }

    @Test
    fun rendersPreparedInlinePngAndGoesBackToPlainTextWhenUnavailable() {
        val assets = InstrumentationRegistry.getInstrumentation().context.assets
        val encoded = assets.open("topic-drawer/sunset.png").use { it.readBytes() }
        val html = """<p><b>План встречи</b></p><p>Обсудим готовность макетов и согласуем сроки.</p>
            <img src="workspace-image:0" alt="Иллюстрация к письму">"""
        val prepared = runBlocking {
            prepareMailRichPresentation(html, listOf(0u), { true }) { MailInlineRaster("image/png", encoded) }
        }
        var presentation by mutableStateOf(prepared)
        compose.setContent {
            MediaFixture {
                WorkspaceMailMessage(
                    content = MailMessageContent("Итоги работы", "Анна Волкова", "14 октября 2026 г.", "Обычный текст"),
                    onBack = {},
                    body = { WorkspaceMailRichBody("Обычный текст", presentation) },
                )
            }
        }
        compose.onNodeWithTag("mailRichBody").assertIsDisplayed()
        compose.captureNextFixture("workspaceMailMessage", "and-rich-mail-cid")
        compose.runOnIdle { presentation = null }
        compose.onNodeWithTag("mailRichBody").assertDoesNotExist()
        compose.onNodeWithText("Обычный текст").assertIsDisplayed()
    }
}
