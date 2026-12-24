package com.exordos.workspace.android.chat

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceDivider
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText

data class ChatTopicRow(
    val id: String,
    val topic: String,
    val preview: String? = null,
    val previewAuthor: String? = null,
    val unreadCount: Int = 0,
    val hasMention: Boolean = false,
    val color: Color? = null,
    val done: Boolean = false,
    val selected: Boolean = false,
    val passiveUnread: Boolean = false,
    val notificationMode: String? = null,
)

data class ChatChannelState(
    val title: String,
    val summary: String?,
    val channelId: String,
    val query: String,
    val status: ChatCatalogStatus,
    val topics: List<ChatTopicRow>,
)

private enum class TopicRange { Preview, Active, All }

/** Режимы показа используют порядок снимка и завершённость из Core. */
@Composable
internal fun ChatTopicList(
    state: ChatChannelState,
    onOpenTopic: ((ChatCatalogTarget.Topic) -> Unit)?,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    topPadding: Dp,
    onManageTopic: ((ChatTopicRow, ChatTopicMenuAction) -> Unit)? = null,
) {
    var range by rememberSaveable(state.channelId) { mutableStateOf(TopicRange.Preview.name) }
    val stage = if (state.query.isNotBlank()) TopicRange.All else TopicRange.valueOf(range)
    val visible = when (stage) {
        TopicRange.Preview -> state.topics.take(3)
        TopicRange.Active -> state.topics.filterNot { it.done }
        TopicRange.All -> state.topics
    }
    LazyColumn(
        modifier.fillMaxSize().padding(horizontal = 8.dp).testTag("chatTopicRows"),
        state = rememberLazyListState(),
        contentPadding = PaddingValues(top = topPadding, bottom = 12.dp),
    ) {
        when (state.status) {
            ChatCatalogStatus.Loading -> if (state.topics.isEmpty()) item {
                CircularProgressIndicator(Modifier.padding(16.dp))
            }
            ChatCatalogStatus.Failed -> item {
                TextButton(onClick = onRetry, modifier = Modifier.testTag("chatTopicRetry")) {
                    Text(stringResource(R.string.chat_catalog_retry))
                }
            }
            ChatCatalogStatus.Ready -> if (state.topics.isEmpty()) item {
                Text(stringResource(R.string.chat_topics_empty), Modifier.padding(12.dp), color = WorkspaceSecondary, style = WorkspaceBody)
            }
        }
        items(visible, key = { it.id }) { topic ->
            TopicRow(
                topic,
                onOpenTopic?.let { open -> { open(ChatCatalogTarget.Topic(state.channelId, topic.id)) } },
                onManageTopic?.let { manage -> { action -> manage(topic, action) } },
            )
        }
        if (state.query.isBlank() && state.topics.size > 3) item {
            val next = when {
                stage == TopicRange.Preview && state.topics.count { !it.done } > visible.size -> TopicRange.Active
                visible.size < state.topics.size -> TopicRange.All
                else -> TopicRange.Preview
            }
            TextButton(onClick = { range = next.name }, modifier = Modifier.testTag("chatTopicRange")) {
                Text(stringResource(when (next) {
                    TopicRange.Preview -> R.string.chat_topics_show_less
                    TopicRange.Active -> R.string.chat_topics_show_more
                    TopicRange.All -> R.string.chat_topics_show_all
                }))
            }
        }
    }
}

@Composable
private fun TopicRow(row: ChatTopicRow, onClick: (() -> Unit)?, onManage: ((ChatTopicMenuAction) -> Unit)?) {
    var menu by remember(row.id) { mutableStateOf(false) }
    Box {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 64.dp).clip(RoundedCornerShape(8.dp))
                .testTag("chatTopic-${row.topic}")
                .then(if (row.selected) {
                    Modifier.background(WorkspaceSurface).semantics { selected = true }
                } else {
                    Modifier.drawBehind {
                        val stroke = 1.dp.toPx()
                        val y = size.height - stroke / 2
                        drawLine(WorkspaceDivider, Offset(0f, y), Offset(size.width, y), stroke)
                    }
                })
                .then(when {
                    onClick != null && onManage != null -> Modifier.combinedClickable(
                        role = Role.Button, onClick = onClick,
                        onLongClickLabel = stringResource(R.string.chat_topic_actions), onLongClick = { menu = true },
                    )
                    onClick != null -> Modifier.clickable(role = Role.Button, onClick = onClick)
                    else -> Modifier
                })
                .padding(horizontal = 8.dp, vertical = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier.size(width = 3.dp, height = 48.dp).clip(CircleShape)
                    .background(row.color ?: WorkspaceAccent),
            )
            Column(Modifier.weight(1f)) {
                Text(
                    "# ${row.topic}", color = WorkspaceText, style = WorkspaceLabel, maxLines = 1,
                    overflow = TextOverflow.Ellipsis, textDecoration = if (row.done) TextDecoration.LineThrough else null,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    row.previewAuthor?.let {
                        Text(it, Modifier.widthIn(max = 112.dp), color = WorkspaceAccent, style = WorkspaceCaption,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    row.preview?.let {
                        Text(it, Modifier.weight(1f), color = WorkspaceSecondary, style = WorkspaceCaption,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
            val notificationLabel = when (row.notificationMode) {
                "mute" -> R.string.chat_topic_notification_muted
                "unmute" -> R.string.chat_topic_notification_enabled
                "follow" -> R.string.chat_topic_notification_followed
                "default" -> R.string.chat_topic_notification_inherited
                else -> null
            }
            if (row.hasMention || row.unreadCount > 0 || notificationLabel != null) {
                Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(3.dp)) {
                    if (row.hasMention || row.unreadCount > 0) UnreadBadge(row.unreadCount, row.hasMention, row.passiveUnread)
                    if (notificationLabel != null) {
                        Icon(
                            painterResource(if (row.notificationMode == "mute") R.drawable.workspace_topic_muted else R.drawable.workspace_topic_notification),
                            stringResource(notificationLabel),
                            Modifier.size(20.dp),
                            tint = WorkspaceSecondary,
                        )
                    }
                }
            }
        }
        if (onManage != null) DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
            val actions = listOf(
                ChatTopicMenuAction.Notifications to R.string.chat_topic_notifications,
                ChatTopicMenuAction.MarkRead to R.string.chat_topic_mark_read,
                ChatTopicMenuAction.ToggleDone to if (row.done) R.string.chat_topic_restore else R.string.chat_topic_complete,
                ChatTopicMenuAction.Rename to R.string.chat_topic_rename,
            )
            for ((action, label) in actions) {
                DropdownMenuItem(
                    text = { Text(stringResource(label)) },
                    enabled = action != ChatTopicMenuAction.MarkRead || row.unreadCount > 0,
                    modifier = Modifier.testTag("chatTopicAction-${action.name}"),
                    onClick = { menu = false; onManage(action) },
                )
            }
        }
    }
}
