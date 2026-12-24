package com.exordos.workspace.android.auth

internal data class WorkspaceLinkRequest(val id: Long, val address: String)

internal data class WorkspaceTopicDestination(val streamId: String, val topicId: String)
