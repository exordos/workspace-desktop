package com.exordos.workspace.android.chat

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.exordos.workspace.android.shell.messageResource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.SectionWriteException

/** Удерживает результат очереди для одного разговора при пересоздании экрана Android. */
internal class ChatForwardState {
    var pending by mutableStateOf(false)
        private set
    var queued by mutableStateOf(false)
        private set
    var failure by mutableStateOf<Int?>(null)
        private set
    private var uncertainSources by mutableStateOf(emptySet<String>())

    fun canForward(messageId: String): Boolean = messageId !in uncertainSources

    fun clearResult() {
        if (pending) return
        queued = false
        failure = null
    }

    fun send(scope: CoroutineScope, messageId: String, request: suspend () -> String) {
        if (pending || !canForward(messageId)) return
        clearResult()
        pending = true
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                ensureActive()
                request()
                ensureActive()
                queued = true
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (issue is SectionWriteException.UnknownOutcome) uncertainSources = uncertainSources + messageId
                failure = issue.messageResource()
            } finally {
                pending = false
            }
        }
    }
}
