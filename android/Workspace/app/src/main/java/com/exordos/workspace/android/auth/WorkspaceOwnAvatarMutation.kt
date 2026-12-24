package com.exordos.workspace.android.auth

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import com.exordos.workspace.android.shell.decodeWorkspaceAvatar
import com.exordos.workspace.android.shell.messageResource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException

internal data class WorkspaceOwnAvatarPhoto(val exists: Boolean, val image: ImageBitmap?)

/** Удерживает отправку фото и обязательную сверку в текущем рабочем показе. */
internal class WorkspaceOwnAvatarMutation {
    var busy by mutableStateOf(false)
        private set
    var needsVerification by mutableStateOf(false)
        private set
    var writeError by mutableStateOf<Int?>(null)
        private set
    var confirmed by mutableStateOf<WorkspaceOwnAvatarPhoto?>(null)
        private set

    fun apply(scope: CoroutineScope, write: suspend () -> Unit, read: suspend () -> ByteArray?) {
        if (busy || needsVerification) return
        busy = true
        writeError = null
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                ensureActive()
                try {
                    write()
                } catch (_: SectionWriteException.UnknownOutcome) {
                    // Сверяем облачное состояние, поскольку запись могла завершиться.
                } catch (issue: SectionWriteException) {
                    ensureActive()
                    writeError = issue.messageResource()
                    return@launch
                }
                ensureActive()
                needsVerification = true
                refresh(read)
            } finally {
                busy = false
            }
        }
    }

    fun retry(scope: CoroutineScope, read: suspend () -> ByteArray?) {
        if (busy || !needsVerification) return
        busy = true
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                refresh(read)
            } finally {
                busy = false
            }
        }
    }

    private suspend fun refresh(read: suspend () -> ByteArray?) {
        currentCoroutineContext().ensureActive()
        val result = try {
            read()
        } catch (_: SectionReadException) {
            return
        }
        val photo = WorkspaceOwnAvatarPhoto(result != null, result?.let { decodeWorkspaceAvatar(it) })
        currentCoroutineContext().ensureActive()
        confirmed = photo
        needsVerification = false
    }
}
