package com.exordos.workspace.android.chat

import android.graphics.BitmapFactory
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.workspace_android.ChatCatalogSubscription

/** Подписка Core проверяет доступ. Изображение в памяти привязано к её версии снимка. */
@Composable
internal fun chatCatalogAvatar(subscription: ChatCatalogSubscription?, row: ChatCatalogRow): ImageBitmap? {
    val version = row.avatarRevision ?: return null
    val source = subscription ?: return null
    val streamId = when (val target = row.target) {
        is ChatCatalogTarget.Channel -> target.channelId
        is ChatCatalogTarget.Direct -> target.chatId
        is ChatCatalogTarget.Topic -> return null
    }
    return key(source, streamId, version) {
        var image by remember { mutableStateOf<ImageBitmap?>(null) }
        LaunchedEffect(Unit) {
            val bytes = source.loadAvatar(streamId, version)
            image = bytes?.let { withContext(Dispatchers.Default) { decodeCatalogAvatar(it) } }
        }
        image
    }
}

/** Декодирует небольшой аватар для строки каталога в масштабе 40 dp. */
private fun decodeCatalogAvatar(bytes: ByteArray): ImageBitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
    val options = BitmapFactory.Options().apply {
        inSampleSize = Integer.highestOneBit(maxOf(bounds.outWidth, bounds.outHeight) / 160).coerceAtLeast(1)
    }
    return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)?.asImageBitmap()
}
