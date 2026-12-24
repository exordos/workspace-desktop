package com.exordos.workspace.android.mail

import android.content.res.Resources
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.ColorDrawable
import android.text.Html
import android.text.SpannableString
import android.text.style.URLSpan
import android.util.TypedValue
import android.widget.TextView
import androidx.core.content.res.ResourcesCompat
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.viewinterop.AndroidView
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceText
import java.io.IOException
import java.nio.ByteBuffer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import uniffi.workspace_android.AttachmentException
import uniffi.workspace_android.MailAttachmentRoute
import uniffi.workspace_android.MailInlineRaster
import uniffi.workspace_android.MailRichDocument

private const val MAX_INLINE_RASTER_BYTES = 5 * 1024 * 1024
private const val MAX_INLINE_BITMAP_BYTES = 12 * 1024 * 1024
private const val MAX_INLINE_IMAGES = 20
private val supportedMimeTypes = setOf("image/png", "image/jpeg", "image/gif", "image/webp")
private val imageTag = Regex("""<img\b[^>]*>""", RegexOption.IGNORE_CASE)
private val localImageTag = Regex("""<img src="workspace-image:(\d+)" alt="([^"]*)">""")

internal data class MailRichPresentation(val document: String, val rasters: Map<UInt, Bitmap>)

/** Удерживает отдельный отзываемый маршрут чтения тела до ухода с открытого письма. */
@Composable
internal fun ConnectedMailRichBody(
    plainText: String,
    createRoute: () -> MailAttachmentRoute,
    isCurrent: () -> Boolean,
) {
    val stillCurrent by rememberUpdatedState(isCurrent)
    var route by remember { mutableStateOf<MailAttachmentRoute?>(null) }
    DisposableEffect(Unit) {
        val source = if (stillCurrent()) {
            try {
                createRoute()
            } catch (_: AttachmentException) {
                null
            }
        } else null
        route = source
        onDispose {
            source?.let { handle ->
                try { handle.stop() } finally { handle.close() }
            }
        }
    }

    val current = route
    val presentation by produceState<MailRichPresentation?>(null, current) {
        value = null
        if (current == null || !stillCurrent()) return@produceState
        try {
            followMailRichRevisions(
                isCurrent = stillCurrent,
                revision = current::richRevision,
                onInvalidated = { value = null },
            ) {
                var acquired: MailRichDocument? = null
                try {
                    withContext(NonCancellable) {
                        acquired = current.loadRichDocument()
                    }
                    ensureActive()
                    val document = acquired ?: return@followMailRichRevisions false
                    val result = prepareMailRichPresentation(
                        document.safeHtml(),
                        document.inlineImageIndexes(),
                        isCurrent = stillCurrent,
                        load = document::loadInlineRaster,
                    ) ?: return@followMailRichRevisions false
                    ensureActive()
                    if (!stillCurrent()) return@followMailRichRevisions false
                    // Декодирование на стороне Android могло завершиться после отзыва редакции.
                    document.inlineImageIndexes()
                    value = result
                    document.awaitInvalidated()
                    ensureActive()
                    true
                } finally {
                    acquired?.close()
                }
            }
        } catch (_: AttachmentException) {
            ensureActive()
            value = null
        } catch (_: IOException) {
            ensureActive()
        } catch (_: IllegalArgumentException) {
            ensureActive()
        } catch (_: IllegalStateException) {
            ensureActive()
        }
    }
    if (stillCurrent()) WorkspaceMailRichBody(plainText, presentation)
}

/** Перечитывает действующее письмо только после смены его нативной редакции. */
internal suspend fun followMailRichRevisions(
    isCurrent: () -> Boolean,
    revision: () -> ULong?,
    onInvalidated: () -> Unit,
    showAndObserve: suspend () -> Boolean,
) {
    while (isCurrent()) {
        val initial = revision() ?: return
        val invalidated = try {
            showAndObserve()
        } catch (_: AttachmentException.StaleSession) {
            true
        }
        currentCoroutineContext().ensureActive()
        if (!invalidated) return
        onInvalidated()
        val next = revision() ?: return
        if (next == initial) return
        // События одной серверной правки могут прийти несколькими уведомлениями.
        delay(250)
    }
}

/** Получает ограниченные локальные растры из подтверждённых индексов текущего письма. */
internal suspend fun prepareMailRichPresentation(
    document: String,
    indexes: List<UInt>,
    isCurrent: () -> Boolean,
    load: suspend (UInt) -> MailInlineRaster,
): MailRichPresentation? {
    // TextView не сохраняет ячейки таблиц. Текстовая версия оставляет их читаемыми.
    if (!isCurrent() || document.contains("<table", ignoreCase = true)) return null
    val rasters = mutableMapOf<UInt, Bitmap>()
    var remaining = MAX_INLINE_BITMAP_BYTES
    for (index in indexes.distinct().take(MAX_INLINE_IMAGES)) {
        if (!isCurrent()) return null
        val raster = load(index)
        if (!isCurrent()) return null
        val bitmap = withContext(Dispatchers.Default) { decodeInlineRaster(raster, remaining) } ?: return null
        remaining -= bitmap.allocationByteCount
        rasters[index] = bitmap
    }
    if (!isCurrent()) return null
    return MailRichPresentation(document, rasters)
}

private fun decodeInlineRaster(raster: MailInlineRaster, remaining: Int): Bitmap? {
    if (remaining <= 0 || raster.bytes.size > MAX_INLINE_RASTER_BYTES || raster.contentType !in supportedMimeTypes) return null
    val source = ImageDecoder.createSource(ByteBuffer.wrap(raster.bytes))
    val bitmap = ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
        val width = info.size.width
        val height = info.size.height
        if (width !in 1..8192 || height !in 1..8192 || width.toLong() * height > 16_000_000L) throw IOException()
        val scale = minOf(
            1.0,
            1024.0 / maxOf(width, height),
            kotlin.math.sqrt(remaining.toDouble() / (width.toLong() * height * 4)),
        )
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        decoder.setTargetSize((width * scale).toInt().coerceAtLeast(1), (height * scale).toInt().coerceAtLeast(1))
    }
    if (bitmap.allocationByteCount <= remaining) return bitmap
    bitmap.recycle()
    return null
}

/** Передаёт только локальные картинки. Удаляет любые действия ссылок перед показом. */
internal fun formatMailRichText(
    resources: Resources,
    presentation: MailRichPresentation,
    width: Int,
): SpannableString {
    val body = presentation.document.substringAfter("<body>").substringBeforeLast("</body>")
    val source = imageTag.replace(body) { tag ->
        val image = localImageTag.matchEntire(tag.value)
        val index = image?.groupValues?.get(1)?.toUIntOrNull()
        if (index != null && index in presentation.rasters) tag.value else image?.groupValues?.get(2).orEmpty()
    }
    val html = Html.fromHtml(source, Html.FROM_HTML_MODE_COMPACT, { ref ->
        val index = ref?.takeIf { it.startsWith("workspace-image:") }
            ?.removePrefix("workspace-image:")?.toUIntOrNull()
        val raster = index?.let(presentation.rasters::get)
        if (raster == null) {
            ColorDrawable(Color.TRANSPARENT).apply { setBounds(0, 0, 0, 0) }
        } else {
            val drawWidth = minOf(width.coerceAtLeast(1), raster.width)
            BitmapDrawable(resources, raster).apply {
                setBounds(0, 0, drawWidth, (raster.height.toLong() * drawWidth / raster.width).toInt().coerceAtLeast(1))
            }
        }
    }, null)
    return SpannableString(html).apply {
        for (link in getSpans(0, length, URLSpan::class.java)) removeSpan(link)
    }
}

/** Использует нативные текстовые spans внутри общей прокрутки письма. */
@Composable
internal fun WorkspaceMailRichBody(plainText: String, presentation: MailRichPresentation?) {
    if (presentation == null) {
        Text(plainText, color = WorkspaceText, style = WorkspaceBody, modifier = Modifier.testTag("mailPlainBody"))
        return
    }
    val resources = LocalContext.current.resources
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val width = if (constraints.hasBoundedWidth) constraints.maxWidth else resources.displayMetrics.widthPixels
        val rendered by produceState<SpannableString?>(null, presentation, width, resources) {
            value = null
            value = try {
                withContext(Dispatchers.Default) { formatMailRichText(resources, presentation, width) }
            } catch (_: RuntimeException) {
                ensureActive()
                null
            }
        }
        val text = rendered
        if (text.isNullOrBlank()) {
            Text(plainText, color = WorkspaceText, style = WorkspaceBody, modifier = Modifier.testTag("mailPlainBody"))
        } else {
            AndroidView(
                factory = { context ->
                    TextView(context).apply {
                        autoLinkMask = 0
                        linksClickable = false
                        movementMethod = null
                        includeFontPadding = false
                        typeface = ResourcesCompat.getFont(context, R.font.inter_regular)
                        setTextColor(WorkspaceText.toArgb())
                        setTextSize(TypedValue.COMPLEX_UNIT_SP, WorkspaceBody.fontSize.value)
                    }
                },
                modifier = Modifier.fillMaxWidth().testTag("mailRichBody"),
                onRelease = { it.text = "" },
                update = { it.text = text },
            )
        }
    }
}
