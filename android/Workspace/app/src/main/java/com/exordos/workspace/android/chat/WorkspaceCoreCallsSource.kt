package com.exordos.workspace.android.chat

import java.time.Instant
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.workspace_android.AndroidWorkspaceCallMedia
import uniffi.workspace_android.ChatConversation
import uniffi.workspace_android.WorkspaceCallException
import uniffi.workspace_android.WorkspaceCallSession
import uniffi.workspace_android.WorkspaceCallStatus

/** Нативная история принимает только идентификаторы из точной темы. */
internal class WorkspaceCoreCallsSource(
    private val conversation: ChatConversation,
    private val date: DateTimeFormatter,
) : WorkspaceCallsSource {
    override suspend fun list() = conversation.listWorkspaceCalls().map {
        WorkspaceCallListItem(it.id, format(it.createdAt))
    }

    override suspend fun check(id: String) = when (conversation.checkWorkspaceCall(id)) {
        WorkspaceCallStatus.ACTIVE -> WorkspaceCallStatusUi.Active
        WorkspaceCallStatus.ENDED -> WorkspaceCallStatusUi.Ended
    }

    override suspend fun create(id: String): WorkspaceCallListItem {
        val created = conversation.createWorkspaceCall(id)
        return WorkspaceCallListItem(created.id, format(created.createdAt))
    }

    override suspend fun join(id: String, room: WorkspaceCallRoom): WorkspaceCallAccess {
        val media = room as WorkspaceLiveKitRoom
        try {
            val session = conversation.joinWorkspaceCall(id, object : AndroidWorkspaceCallMedia {
                override suspend fun connect(endpoint: String, token: String) {
                    try {
                        media.connect(endpoint, token)
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        // Через мост проходит только тип. Ошибка SDK может включать адрес.
                        throw WorkspaceCallException.Media()
                    }
                }

                override suspend fun disconnect() = withContext(Dispatchers.Main.immediate) {
                    try {
                        media.revoke()
                    } catch (_: Exception) {
                        throw WorkspaceCallException.Media()
                    }
                }
            })
            return CoreCallAccess(session)
        } catch (_: WorkspaceCallException.Ended) {
            throw WorkspaceCallEnded()
        }
    }

    private fun format(value: String): String? = try {
        date.format(Instant.parse(value))
    } catch (_: DateTimeParseException) {
        null
    }
}

private class CoreCallAccess(private val session: WorkspaceCallSession) : WorkspaceCallAccess {
    override suspend fun leave() = session.leave()
    override fun stop() = session.stop()
    override fun close() = session.close()
}
