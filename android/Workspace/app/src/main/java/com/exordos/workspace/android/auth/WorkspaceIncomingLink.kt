package com.exordos.workspace.android.auth

import com.exordos.workspace.android.notifications.WorkspaceNotificationTarget
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import uniffi.workspace_android.SessionSnapshot
import uniffi.workspace_android.SessionStatus

internal data class WorkspaceLinkRequest(
    val id: Long,
    val address: String,
    val notification: WorkspaceNotificationTarget? = null,
) {
    /** Выбирает кандидата по владельцу, экземпляр входа и цель подтверждает Core. */
    fun canResolveWith(session: SessionSnapshot): Boolean =
        session.status == SessionStatus.ACTIVE && (notification == null || notification.owner == session.owner)
}

/** Не снимает ожидающую ссылку, пока текущий вход сохраняет редакцию. */
internal fun WorkspaceLinkRequest?.readyToRoute(editors: WorkspaceEditingSession?): WorkspaceLinkRequest? =
    takeUnless { editors?.blocksIncomingLink == true }

internal data class WorkspaceTopicDestination(val streamId: String, val topicId: String)
