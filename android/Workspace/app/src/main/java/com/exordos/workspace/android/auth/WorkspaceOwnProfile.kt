package com.exordos.workspace.android.auth

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.decodeWorkspaceAvatar
import com.exordos.workspace.android.shell.readWorkspaceSection
import uniffi.workspace_android.OwnProfileDetails
import uniffi.workspace_android.OwnProfilePresence
import uniffi.workspace_android.SessionSnapshot
import uniffi.workspace_android.SessionStatus
import uniffi.workspace_android.WorkspaceProfile

/** Читает данные только для показанного активного поколения и сохраняет подпись входа при сбое. */
@Composable
internal fun workspaceProfileDisplay(
    profile: WorkspaceProfile,
    snapshot: SessionSnapshot?,
    refresh: Int,
    verifiedPhoto: WorkspaceOwnAvatarPhoto? = null,
): Pair<WorkspaceProfileDisplay, OwnProfileDetails?>? {
    if (snapshot == null) return null
    val fallbackName = snapshot.login?.takeIf { it.isNotBlank() } ?: snapshot.owner.server
    val fallback = WorkspaceProfileDisplay(name = fallbackName, login = null)
    if (snapshot.status != SessionStatus.ACTIVE) return fallback to null

    var details by remember(profile, snapshot.owner, snapshot.generation) {
        mutableStateOf<Pair<WorkspaceProfileDisplay, OwnProfileDetails>?>(null)
    }
    var avatar by remember(profile, snapshot.owner, snapshot.generation) { mutableStateOf<ImageBitmap?>(null) }
    var hasAvatar by remember(profile, snapshot.owner, snapshot.generation) { mutableStateOf(false) }
    LaunchedEffect(profile, snapshot.owner, snapshot.generation, verifiedPhoto) {
        if (verifiedPhoto != null) return@LaunchedEffect
        val result = readWorkspaceSection { profile.loadOwnAvatar(snapshot.owner, snapshot.generation) }
        if (result is SectionRead.Data) {
            val image = result.value?.let { decodeWorkspaceAvatar(it) }
            avatar = image
            hasAvatar = result.value != null
        }
    }
    LaunchedEffect(profile, snapshot.owner, snapshot.generation, refresh) {
        val result = readWorkspaceSection { profile.loadOwnProfile(snapshot.owner, snapshot.generation) }
        if (result is SectionRead.Data) {
            val current = result.value
            val displayName = current.displayName.ifBlank { fallbackName }
            val login = (current.email ?: snapshot.login)?.takeUnless { it.isBlank() || it == displayName }
            val status = listOfNotNull(current.statusEmoji, current.statusText)
                .filter(String::isNotBlank).joinToString(" ").takeIf(String::isNotEmpty)
            details = WorkspaceProfileDisplay(
                name = displayName,
                login = login,
                statusText = status,
                presence = when (current.presence) {
                    OwnProfilePresence.ACTIVE -> R.string.auth_presence_active
                    OwnProfilePresence.IDLE -> R.string.auth_presence_idle
                    OwnProfilePresence.OFFLINE -> R.string.auth_presence_offline
                    OwnProfilePresence.DO_NOT_DISTURB -> R.string.auth_presence_busy
                    null -> null
                },
            ) to current
        }
    }
    return (details?.first ?: fallback).copy(
        avatar = if (verifiedPhoto == null) avatar else verifiedPhoto.image,
        hasAvatar = verifiedPhoto?.exists ?: hasAvatar,
    ) to details?.second
}
