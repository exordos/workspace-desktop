package com.exordos.workspace.android.auth

import com.exordos.workspace.android.shell.WorkspaceEditingSession

internal data class WorkspaceLinkRequest(val id: Long, val address: String)

/** Не снимает ожидающую ссылку, пока текущий вход сохраняет редакцию. */
internal fun WorkspaceLinkRequest?.readyToRoute(editors: WorkspaceEditingSession?): WorkspaceLinkRequest? =
    takeUnless { editors?.blocksIncomingLink == true }

internal data class WorkspaceTopicDestination(val streamId: String, val topicId: String)
