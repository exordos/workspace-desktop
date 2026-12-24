package com.exordos.workspace.android.shell

import android.graphics.Bitmap
import android.graphics.ImageDecoder
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.nio.charset.CodingErrorAction
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import uniffi.workspace_android.WorkspaceAttachmentInfo

private const val RasterBytes = 5 * 1024 * 1024
private const val TextBytes = 256 * 1024
private const val TextCharacters = 16_000
private const val ChunkBytes = 64 * 1024
private const val RasterMaximumSide = 8192
private const val RasterMaximumPixels = 16_000_000L
private const val RasterOutputSide = 1280

internal sealed interface WorkspacePreviewBody {
    data class Text(val content: String) : WorkspacePreviewBody
    data class Raster(val image: Bitmap) : WorkspacePreviewBody
}

internal class WorkspaceUnsupportedPreview : IOException()

private enum class WorkspacePreviewFormat(val maximumBytes: Int) { Text(TextBytes), Raster(RasterBytes) }

private fun workspacePreviewFormat(mime: String?): WorkspacePreviewFormat? = when (mime) {
    "image/png", "image/jpeg", "image/gif", "image/webp" -> WorkspacePreviewFormat.Raster
    "text/plain", "text/csv" -> WorkspacePreviewFormat.Text
    else -> null
}

/** Кнопка просмотра отображается только для разрешённого типа и размера. */
internal fun canPreviewWorkspaceAttachment(info: WorkspaceAttachmentInfo): Boolean =
    workspacePreviewFormat(info.contentType)?.let { type ->
        info.sizeBytes?.let { it in 1uL..type.maximumBytes.toULong() } ?: true
    } == true

/**
 * Читает одну подтверждённую копию только в ограниченный буфер памяти.
 * Чанки и буфер очищаются также при ошибке или отзыве маршрута.
 */
internal suspend fun readWorkspacePreviewBody(
    info: WorkspaceAttachmentInfo,
    read: (UInt) -> ByteArray,
): WorkspacePreviewBody {
    val type = workspacePreviewFormat(info.contentType) ?: throw WorkspaceUnsupportedPreview()
    if (!canPreviewWorkspaceAttachment(info)) throw WorkspaceUnsupportedPreview()
    val buffer = ByteArray(info.sizeBytes?.toInt() ?: type.maximumBytes)
    var length = 0
    try {
        while (true) {
            currentCoroutineContext().ensureActive()
            val chunk = read(minOf(ChunkBytes, buffer.size - length + 1).toUInt())
            try {
                if (chunk.isEmpty()) break
                if (chunk.size > buffer.size - length) throw WorkspaceUnsupportedPreview()
                chunk.copyInto(buffer, destinationOffset = length)
                length += chunk.size
            } finally {
                chunk.fill(0)
            }
        }
        if (length == 0) throw WorkspaceUnsupportedPreview()
        val content = ByteBuffer.wrap(buffer, 0, length).slice()
        return when (type) {
            WorkspacePreviewFormat.Text -> WorkspacePreviewBody.Text(decodeWorkspacePreviewText(content))
            WorkspacePreviewFormat.Raster -> {
                if (!hasWorkspacePreviewImageHeader(content, info.contentType)) throw WorkspaceUnsupportedPreview()
                WorkspacePreviewBody.Raster(decodeWorkspacePreviewImage(content, info.contentType))
            }
        }
    } finally {
        buffer.fill(0)
    }
}

private fun decodeWorkspacePreviewText(content: ByteBuffer): String {
    val decoded = try {
        Charsets.UTF_8.newDecoder()
            .onMalformedInput(CodingErrorAction.REPORT)
            .onUnmappableCharacter(CodingErrorAction.REPORT)
            .decode(content)
    } catch (_: CharacterCodingException) {
        throw WorkspaceUnsupportedPreview()
    }
    if (decoded.length > TextCharacters || decoded.any { it.isISOControl() && it !in "\r\n\t" }) {
        throw WorkspaceUnsupportedPreview()
    }
    return decoded.toString().removePrefix("\uFEFF")
}

private fun hasWorkspacePreviewImageHeader(data: ByteBuffer, mime: String?): Boolean {
    fun matches(offset: Int, vararg signature: Int) = data.limit() >= offset + signature.size &&
        signature.indices.all { (data.get(offset + it).toInt() and 0xff) == signature[it] }
    return when (mime) {
        "image/png" -> matches(0, 0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a)
        "image/jpeg" -> matches(0, 0xff, 0xd8, 0xff)
        "image/gif" -> matches(0, 0x47, 0x49, 0x46, 0x38, 0x37, 0x61) || matches(0, 0x47, 0x49, 0x46, 0x38, 0x39, 0x61)
        "image/webp" -> matches(0, 0x52, 0x49, 0x46, 0x46) && matches(8, 0x57, 0x45, 0x42, 0x50)
        else -> false
    }
}

private fun decodeWorkspacePreviewImage(content: ByteBuffer, declaredType: String?): Bitmap =
    ImageDecoder.decodeBitmap(ImageDecoder.createSource(content)) { decoder, header, _ ->
        val (width, height) = header.size.run { width to height }
        if (header.mimeType != declaredType || width !in 1..RasterMaximumSide || height !in 1..RasterMaximumSide ||
            width.toLong() * height > RasterMaximumPixels
        ) throw WorkspaceUnsupportedPreview()
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        val edge = maxOf(width, height)
        if (edge > RasterOutputSide) {
            decoder.setTargetSize(
                (width * RasterOutputSide / edge).coerceAtLeast(1),
                (height * RasterOutputSide / edge).coerceAtLeast(1),
            )
        }
    }
