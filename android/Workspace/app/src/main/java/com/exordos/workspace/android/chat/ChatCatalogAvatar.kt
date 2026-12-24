package com.exordos.workspace.android.chat

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import com.exordos.workspace.android.shell.decodeWorkspaceAvatar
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
            image = bytes?.let { decodeWorkspaceAvatar(it, targetPixels = 160) }
        }
        image
    }
}
