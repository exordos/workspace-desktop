package com.exordos.workspace.android.chat

import android.content.ContentResolver
import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.WorkspaceDocumentInfo
import com.exordos.workspace.android.shell.withStagedWorkspaceDocument
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.AttachmentException
import uniffi.workspace_android.AttachmentStagingKind
import uniffi.workspace_android.ChatConversation
import uniffi.workspace_android.ChatUploadedAttachment

/** Подготовленные файлы принадлежат конкретному открытому разговору, а не сохранённому тексту. */
internal class ChatComposerFiles(private val scope: CoroutineScope) {
    private class Entry(val key: String) {
        var name by mutableStateOf<String?>(null)
        var sizeBytes by mutableStateOf<Long?>(null)
        var error by mutableStateOf<Int?>(null)
        var receipt by mutableStateOf<ChatUploadedAttachment?>(null)
        var job: Job? = null
        var ownedBySend = false
    }

    private val entries = mutableStateListOf<Entry>()
    val any: Boolean get() = entries.isNotEmpty()
    val ready: Boolean get() = entries.all { it.receipt != null }
    val previews: List<ChatAttachmentPreview> get() = entries.map {
        ChatAttachmentPreview(it.key, it.name, it.receipt == null && it.error == null, it.error, it.sizeBytes)
    }

    /** Передаёт квитанции команде до первого suspend. Закрытие композера их больше не отзовёт. */
    fun takeForSend(): List<ChatUploadedAttachment> = entries.mapNotNull { entry ->
        entry.receipt?.also { entry.ownedBySend = true }
    }

    fun add(editors: WorkspaceEditingSession, conversation: ChatConversation, resolver: ContentResolver, uri: Uri) {
        prepare({ editors.active }) { metadata, takeReceipt ->
            var info: WorkspaceDocumentInfo? = null
            withStagedWorkspaceDocument(resolver, uri, create = { document ->
                info = document
                editors.profile.createAttachmentStaging(editors.owner, editors.generation,
                    document.name, document.mimeType, AttachmentStagingKind.CHAT)
            }) { staged ->
                info?.let(metadata)
                coroutineScope {
                    val cancellation = launch(start = CoroutineStart.UNDISPATCHED) {
                        try { awaitCancellation() } finally { withContext(NonCancellable + Dispatchers.IO) { staged.stop() } }
                    }
                    try {
                        withContext(NonCancellable) { takeReceipt(conversation.uploadAttachment(staged)) }
                    } finally {
                        cancellation.cancel()
                    }
                }
            }
        }
    }

    /** Принимает квитанцию внутри вызова, чтобы отмена suspend не потеряла уже поднятый объект. */
    fun prepare(
        isCurrent: () -> Boolean,
        upload: suspend ((WorkspaceDocumentInfo) -> Unit, (ChatUploadedAttachment) -> Unit) -> Unit,
    ) {
        if (!isCurrent()) return
        val entry = Entry(UUID.randomUUID().toString())
        entries.add(entry)
        entry.job = scope.launch {
            var received: ChatUploadedAttachment? = null
            try {
                upload({ info -> entry.name = info.name; entry.sizeBytes = info.sizeBytes }, { received = it })
                ensureActive()
                if (isCurrent() && entry in entries) {
                    entry.receipt = checkNotNull(received)
                    received = null
                }
            } catch (issue: AttachmentException) {
                ensureActive()
                entry.error = when (issue) {
                    is AttachmentException.UnknownOutcome -> R.string.chat_attachment_upload_unknown
                    is AttachmentException.TooLarge -> R.string.chat_attachment_too_large
                    else -> R.string.chat_attachment_upload_failed
                }
            } catch (_: IOException) {
                ensureActive()
                entry.error = R.string.chat_attachment_upload_failed
            } catch (_: SecurityException) {
                ensureActive()
                entry.error = R.string.chat_attachment_upload_failed
            } finally {
                received?.let { discard(it) }
            }
        }
    }

    fun remove(key: String) {
        val entry = entries.firstOrNull { it.key == key } ?: return
        entries.remove(entry)
        entry.job?.cancel()
        if (entry.ownedBySend) return
        entry.receipt?.let { receipt ->
            scope.launch(start = CoroutineStart.UNDISPATCHED) { discard(receipt) }
        }
    }

    fun clear() { entries.map { it.key }.forEach(::remove) }

    fun accepted(receipts: List<ChatUploadedAttachment>) {
        entries.removeAll { it.receipt in receipts }
        receipts.forEach { it.close() }
    }

    suspend fun rejected(receipts: List<ChatUploadedAttachment>) {
        for (receipt in receipts) {
            val entry = entries.firstOrNull { it.receipt === receipt }
            if (entry == null) discard(receipt) else entry.ownedBySend = false
        }
    }

    private suspend fun discard(receipt: ChatUploadedAttachment) = withContext(NonCancellable) {
        try {
            receipt.discard()
        } catch (_: AttachmentException) {
            // Устаревший вход не может изменить вложение. Освобождаем локальную ссылку.
        } finally {
            receipt.close()
        }
    }
}
