package com.exordos.workspace.android.auth

import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import uniffi.workspace_android.SessionException

/** Принимает результат UniFFI до проверки отмены и освобождает его, пока владелец не сменился. */
internal suspend fun <T : Any> acquireAuthHandle(
    acquire: suspend () -> T,
    release: suspend (T) -> Unit,
    accept: (T) -> Unit,
) {
    currentCoroutineContext().ensureActive()
    var pending: T? = null
    try {
        withContext(NonCancellable) {
            pending = acquire()
        }
        currentCoroutineContext().ensureActive()
        val handle = checkNotNull(pending)
        accept(handle)
        pending = null
    } finally {
        pending?.let { handle ->
            withContext(NonCancellable) { release(handle) }
        }
    }
}

/** Ошибка чтения выбора не мешает восстановлению сессий и выбору первого активного входа. */
internal suspend fun readPreferredAccount(read: suspend () -> String?): String? =
    try {
        read()
    } catch (_: SessionException) {
        null
    }

/** Пока Kotlin-обёртка открыта, передаёт отмену её же Core. shutdown отзывает оставшиеся попытки. */
internal fun <T : Any> cancelLoginIfOpen(
    openProfile: T?,
    attemptProfile: T,
    attemptId: ULong,
    cancel: (ULong) -> Unit,
) {
    if (openProfile === attemptProfile) cancel(attemptId)
}
