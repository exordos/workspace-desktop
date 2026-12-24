package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceDivider
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.readWorkspaceSection
import uniffi.workspace_android.ChatDetails
import uniffi.workspace_android.OwnProfilePresence
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.WorkspaceProfile

/** Не переносит снимок карточки в другой разговор или вход при смене маршрута. */
@Composable
internal fun ConnectedChatDetails(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    streamId: String,
    avatar: ImageBitmap?,
    onBack: () -> Unit,
    peer: Boolean = false,
) {
    val title = if (peer) R.string.chat_details_peer else R.string.chat_details_title
    var attempt by remember(profile, owner, generation, streamId) { mutableIntStateOf(0) }
    val state by produceState<SectionRead<ChatDetails>>(
        SectionRead.Loading, profile, owner, generation, streamId, attempt,
    ) {
        value = SectionRead.Loading
        value = readWorkspaceSection { profile.loadChatDetails(owner, generation, streamId) }
    }
    when (val details = state) {
        SectionRead.Loading -> {
            BackHandler(onBack = onBack)
            Column(Modifier.fillMaxSize()) {
                WorkspaceSectionHeader(stringResource(title), leading = { ChatBackButton(onBack) })
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            }
        }
        is SectionRead.Failed -> WorkspaceSectionProblem(
            title, details.problem, onRetry = { attempt++ }, onBack = onBack,
        )
        is SectionRead.Data -> if (details.value.streamId == streamId && (!peer || details.value.directPeerId != null)) {
            ChatDetailsScreen(details.value, avatar, onBack, peer)
        } else {
            WorkspaceSectionProblem(title, SectionProblem.Stale, onBack = onBack)
        }
    }
}

@Composable
internal fun ChatDetailsScreen(details: ChatDetails, avatar: ImageBitmap?, onBack: () -> Unit, peer: Boolean = false) {
    BackHandler(onBack = onBack)
    Column(Modifier.fillMaxSize().testTag("chatDetails")) {
        val title = if (peer) R.string.chat_details_peer else R.string.chat_details_title
        WorkspaceSectionHeader(stringResource(title), leading = { ChatBackButton(onBack) })
        LazyColumn(Modifier.fillMaxSize().padding(horizontal = 12.dp)) {
            item {
                Row(
                    Modifier.fillMaxWidth().padding(vertical = 12.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val thumbnail = Modifier.size(64.dp).clip(CircleShape)
                    if (avatar != null) {
                        Image(avatar, contentDescription = null, modifier = thumbnail, contentScale = ContentScale.Crop)
                    } else {
                        Box(thumbnail.background(WorkspaceSurface), contentAlignment = Alignment.Center) {
                            Text(details.title.take(1), style = WorkspaceLabel, color = WorkspaceText)
                        }
                    }
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(details.title, color = WorkspaceText, style = WorkspaceLabel, modifier = Modifier.semantics { heading() })
                        details.peerStatus?.takeIf(String::isNotBlank)?.let {
                            Text(it, color = WorkspaceSecondary, style = WorkspaceCaption)
                        }
                        val presence = when (details.peerPresence) {
                            OwnProfilePresence.ACTIVE -> R.string.auth_presence_active
                            OwnProfilePresence.IDLE -> R.string.auth_presence_idle
                            OwnProfilePresence.OFFLINE -> R.string.auth_presence_offline
                            OwnProfilePresence.DO_NOT_DISTURB -> R.string.auth_presence_busy
                            null -> null
                        }
                        presence?.let { Text(stringResource(it), color = WorkspaceSecondary, style = WorkspaceCaption) }
                        if (details.members.isNotEmpty()) {
                            Text(pluralStringResource(R.plurals.chat_details_member_count, details.members.size, details.members.size),
                                color = WorkspaceSecondary, style = WorkspaceCaption)
                        }
                    }
                }
            }
            details.peerEmail?.takeIf(String::isNotBlank)?.let { email ->
                item { DetailsText(stringResource(R.string.chat_details_peer_email), email) }
            }
            val mode = when (details.notificationMode) {
                "all_messages" -> R.string.chat_details_notifications_all
                "mentions_only" -> R.string.chat_details_notifications_mentions
                "muted" -> R.string.chat_details_notifications_muted
                else -> null
            }
            if (mode != null) item {
                DetailsText(stringResource(R.string.chat_details_notifications), stringResource(mode))
            }
            details.description?.takeIf(String::isNotBlank)?.let { description ->
                item { DetailsText(stringResource(R.string.chat_details_description), description) }
            }
            if (details.members.isNotEmpty()) item {
                Text(stringResource(R.string.chat_details_members), Modifier.padding(top = 16.dp, bottom = 8.dp)
                    .semantics { heading() }, color = WorkspaceText, style = WorkspaceLabel)
            }
            items(details.members, key = { it.userId }) { member ->
                val role = when (member.role) {
                    "owner" -> R.string.chat_details_role_owner
                    "administrator" -> R.string.chat_details_role_admin
                    "moderator" -> R.string.chat_details_role_moderator
                    "member" -> R.string.chat_details_role_member
                    "guest" -> R.string.chat_details_role_guest
                    else -> null
                }
                val name = member.displayName ?: stringResource(R.string.chat_details_member_unknown)
                Row(Modifier.fillMaxWidth().padding(vertical = 12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(if (member.isSelf) stringResource(R.string.chat_details_member_self, name) else name,
                        Modifier.weight(1f), color = WorkspaceText, style = WorkspaceBody)
                    role?.let { Text(stringResource(it), color = WorkspaceSecondary, style = WorkspaceCaption) }
                }
                HorizontalDivider(color = WorkspaceDivider)
            }
        }
    }
}

@Composable
private fun DetailsText(label: String, value: String) {
    Column(Modifier.fillMaxWidth().padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(label, Modifier.semantics { heading() }, color = WorkspaceSecondary, style = WorkspaceCaption)
        Text(value, color = WorkspaceText, style = WorkspaceBody)
    }
}
