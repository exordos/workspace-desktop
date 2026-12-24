package com.exordos.workspace.android.chat

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive

/** Хранит статусы только для текущей открытой истории и проверяет видимые карточки по очереди. */
internal class WorkspaceCallCardChecks(
    private val waitForActiveRefresh: suspend () -> Unit = { delay(30_000) },
) {
    val statuses: Map<String, WorkspaceCallStatusUi> get() = status
    private val status = mutableStateMapOf<String, WorkspaceCallStatusUi>()
    private val revision = mutableIntStateOf(0)

    fun retry(id: String) {
        if (status[id] == WorkspaceCallStatusUi.Unavailable) {
            status.remove(id)
            revision.intValue++
        }
    }

    fun refreshOpenCalls() {
        for (id in status.keys.toList()) {
            if (status[id] == WorkspaceCallStatusUi.Active) status.remove(id)
        }
        revision.intValue++
    }

    @Composable
    fun Observe(source: WorkspaceCallsSource?, visible: List<String>, enabled: Boolean, isCurrent: () -> Boolean) {
        LaunchedEffect(this, source, visible, enabled, revision.intValue) {
            if (source == null || !enabled) return@LaunchedEffect
            val candidates = visible.take(MaximumVisibleChecks)
            var targets = candidates.filter { it !in status }
            while (isCurrent()) {
                for (id in targets) {
                    if (!isCurrent()) return@LaunchedEffect
                    val checked = try {
                        source.check(id)
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        WorkspaceCallStatusUi.Unavailable
                    }
                    currentCoroutineContext().ensureActive()
                    if (!isCurrent()) return@LaunchedEffect
                    if (status.size >= MaximumCachedStatuses && id !in status) {
                        status.keys.firstOrNull { it !in visible }?.let { status.remove(it) }
                    }
                    status[id] = checked
                }
                targets = candidates.filter { status[it] == WorkspaceCallStatusUi.Active }
                if (targets.isEmpty()) return@LaunchedEffect
                waitForActiveRefresh()
                currentCoroutineContext().ensureActive()
            }
        }
    }

    private companion object {
        const val MaximumVisibleChecks = 8
        const val MaximumCachedStatuses = 64
    }
}
