package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceDivider
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSearchField
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText

data class ChatChannelShortcut(
    val channelId: String,
    val title: String,
    val initials: String,
    val avatar: ImageBitmap? = null,
)

data class ChatTopicRow(
    val id: String,
    val topic: String,
    val preview: String? = null,
    val previewAuthor: String? = null,
    val unreadCount: Int = 0,
    val hasMention: Boolean = false,
    val color: Color? = null,
)

data class ChatChannelState(
    val title: String,
    val summary: String?,
    val channelId: String,
    val query: String,
    val status: ChatCatalogStatus,
    val topics: List<ChatTopicRow>,
    val shortcuts: List<ChatChannelShortcut> = emptyList(),
)

/** Показывает видимые темы канала и передаёт их идентификаторы владельцу каталога. */
@Composable
fun ChatChannelScreen(
    state: ChatChannelState,
    onBack: () -> Unit,
    onQueryChanged: ((String) -> Unit)?,
    onChannelSelected: (String) -> Unit,
    onOpenTopic: ((ChatCatalogTarget.Topic) -> Unit)?,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    onCreateTopic: (() -> Unit)? = null,
) {
    BackHandler(onBack = onBack)
    Column(modifier.fillMaxSize().testTag("chatChannel")) {
        WorkspaceSectionHeader(
            state.title,
            leading = { ChatBackButton(onBack) },
        )
        state.summary?.let { summary ->
            Text(
                summary,
                Modifier.align(Alignment.CenterHorizontally),
                color = WorkspaceSecondary,
                style = WorkspaceCaption,
            )
        }
        if (onQueryChanged != null) {
            WorkspaceSearchField(
                state.query,
                onQueryChanged,
                stringResource(R.string.chat_topics_search),
                Modifier.padding(horizontal = 12.dp).testTag("chatTopicSearch"),
            )
        }
        HorizontalDivider(color = WorkspaceDivider)
        Row(Modifier.fillMaxSize()) {
            if (state.shortcuts.isNotEmpty()) {
                ChannelShortcuts(state.shortcuts, state.channelId, onChannelSelected)
                Box(Modifier.width(1.dp).fillMaxHeight().background(WorkspaceDivider))
            }
            LazyColumn(Modifier.weight(1f).fillMaxSize().padding(horizontal = 8.dp)) {
                when (state.status) {
                    ChatCatalogStatus.Loading -> item {
                        if (state.topics.isEmpty()) CircularProgressIndicator(Modifier.padding(16.dp))
                    }
                    ChatCatalogStatus.Failed -> item {
                        TextButton(onClick = onRetry, modifier = Modifier.testTag("chatTopicRetry")) {
                            Text(stringResource(R.string.chat_catalog_retry))
                        }
                    }
                    ChatCatalogStatus.Ready -> item {
                        if (state.topics.isEmpty()) {
                            Text(
                                stringResource(R.string.chat_topics_empty),
                                Modifier.padding(12.dp),
                                color = WorkspaceSecondary,
                                style = WorkspaceBody,
                            )
                        }
                    }
                }
                items(state.topics, key = { it.id }) { topic ->
                    TopicRow(topic, onOpenTopic?.let { open -> { open(ChatCatalogTarget.Topic(state.channelId, topic.id)) } })
                }
                if (onCreateTopic != null) {
                    item {
                        TextButton(onClick = onCreateTopic, modifier = Modifier.fillMaxWidth()) {
                            Text(stringResource(R.string.chat_topic_create))
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ChannelShortcuts(
    shortcuts: List<ChatChannelShortcut>,
    selectedId: String,
    onSelect: (String) -> Unit,
) {
    LazyColumn(Modifier.width(62.dp).selectableGroup()) {
        items(shortcuts, key = { it.channelId }) { shortcut ->
            Box(
                Modifier.fillMaxWidth().heightIn(min = 60.dp)
                    .selectable(
                        selected = shortcut.channelId == selectedId,
                        role = Role.Tab,
                        onClick = { onSelect(shortcut.channelId) },
                    )
                    .semantics { contentDescription = shortcut.title },
                contentAlignment = Alignment.Center,
            ) {
                val avatar = Modifier.size(40.dp).clip(CircleShape)
                if (shortcut.avatar != null) {
                    Image(shortcut.avatar, contentDescription = null, modifier = avatar, contentScale = ContentScale.Crop)
                } else {
                    Box(avatar.background(WorkspaceSurface), contentAlignment = Alignment.Center) {
                        Text(shortcut.initials, color = WorkspaceText, style = WorkspaceLabel)
                    }
                }
            }
        }
    }
}

@Composable
private fun TopicRow(row: ChatTopicRow, onClick: (() -> Unit)?) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 64.dp).clip(RoundedCornerShape(8.dp))
            .testTag("chatTopic-${row.topic}")
            .then(if (onClick != null) Modifier.clickable(role = Role.Button, onClick = onClick) else Modifier)
            .padding(horizontal = 8.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.size(width = 3.dp, height = 48.dp).clip(CircleShape)
                .background(row.color ?: WorkspaceAccent),
        )
        Column(Modifier.weight(1f)) {
            Text("# ${row.topic}", color = WorkspaceText, style = WorkspaceLabel, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                row.previewAuthor?.let { Text(it, color = WorkspaceAccent, style = WorkspaceCaption, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                row.preview?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 1, overflow = TextOverflow.Ellipsis) }
            }
        }
        if (row.hasMention || row.unreadCount > 0) UnreadBadge(row.unreadCount, row.hasMention)
    }
    HorizontalDivider(color = WorkspaceDivider)
}
