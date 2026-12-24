package com.exordos.workspace.android.chat

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import uniffi.workspace_android.ChatTextDraft

/** Редакция одного чата в памяти подтверждённого показа. Сохранением владеет Core. */
internal class ChatDraftSession {
    private val lock = Mutex()
    private var revision: ChatTextDraft? = null
    var ready by mutableStateOf(false)
        private set
    var text by mutableStateOf("")
        private set
    var dirty by mutableStateOf(false)
        private set
    private var persisting by mutableStateOf(false)
    val needsFlush: Boolean get() = dirty || persisting
    var sending by mutableStateOf(false)
    var uncertain by mutableStateOf(false)
    var sendProblem by mutableStateOf<Int?>(null)

    suspend fun load(read: suspend () -> ChatTextDraft?) = lock.withLock {
        // Пересозданный экран продолжает работать с последней локальной редакцией.
        if (!ready) {
            revision = read()
            text = revision?.text.orEmpty()
            ready = true
        }
    }

    fun change(value: String) {
        text = value
        dirty = value != revision?.text.orEmpty()
    }

    fun discardUnsaved() = change(revision?.text.orEmpty())

    suspend fun flush(write: suspend (String, ChatTextDraft?) -> ChatTextDraft) = lock.withLock {
        persist(text, write)
    }

    suspend fun send(
        value: String,
        write: suspend (String, ChatTextDraft?) -> ChatTextDraft,
        submit: suspend (String, ChatTextDraft) -> String,
    ) = sendAttachments(value, write) { text, saved -> submit(text, checkNotNull(saved)) }

    /** Очередь может принять только файлы, когда сохранённого текста ещё нет. */
    suspend fun sendAttachments(
        value: String,
        write: suspend (String, ChatTextDraft?) -> ChatTextDraft,
        submit: suspend (String, ChatTextDraft?) -> String,
    ) = lock.withLock {
        submit(value, persist(value, write))
        revision = null
        if (text == value) text = ""
        dirty = text.isNotEmpty()
    }

    private suspend fun persist(
        value: String,
        write: suspend (String, ChatTextDraft?) -> ChatTextDraft,
    ): ChatTextDraft? {
        if (ready && value != revision?.text.orEmpty()) {
            persisting = true
            try {
                revision = write(value, revision)
                dirty = text != revision?.text.orEmpty()
            } finally {
                persisting = false
            }
        }
        return revision
    }
}
