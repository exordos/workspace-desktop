package com.exordos.workspace.android.chat

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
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

sealed interface ChatCatalogTarget {
    data class Direct(val chatId: String) : ChatCatalogTarget
    data class Channel(val channelId: String) : ChatCatalogTarget
    data class Topic(val channelId: String, val topicId: String) : ChatCatalogTarget
}

data class ChatCatalogFolder(val id: String?, val title: String, val unreadCount: Int = 0)

data class ChatCatalogRow(
    val target: ChatCatalogTarget,
    val title: String,
    val avatar: ImageBitmap? = null,
    val initials: String = "",
    val preview: String? = null,
    val previewAuthor: String? = null,
    val lastActivity: String? = null,
    val unreadCount: Int = 0,
    val hasMention: Boolean = false,
    val pinned: Boolean = false,
    val canOpen: Boolean = true,
)

enum class ChatCatalogStatus { Loading, Ready, Failed }

data class ChatCatalogState(
    val query: String,
    val folders: List<ChatCatalogFolder>,
    val selectedFolderId: String?,
    val status: ChatCatalogStatus,
    val rows: List<ChatCatalogRow>,
)

/** Показывает снапшот Core. Фильтрация и маршрутизация выполняются владельцем каталога. */
@Composable
fun ChatCatalogScreen(
    state: ChatCatalogState,
    onQueryChanged: ((String) -> Unit)?,
    onFolderSelected: (String?) -> Unit,
    onOpen: (ChatCatalogTarget) -> Unit,
    onCreate: (() -> Unit)?,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    onRetryFolders: (() -> Unit)? = null,
) {
    Column(modifier.fillMaxSize().testTag("chatCatalog")) {
        WorkspaceSectionHeader(
            title = stringResource(R.string.workspace_section_chat),
            trailing = onCreate?.let { create ->
                {
                    IconButton(onClick = create, modifier = Modifier.testTag("chatCatalogCreate")) {
                        Image(
                            painterResource(R.drawable.workspace_compose),
                            contentDescription = stringResource(R.string.chat_catalog_create),
                            modifier = Modifier.size(32.dp),
                        )
                    }
                }
            },
        )
        if (onQueryChanged != null) {
            WorkspaceSearchField(
                value = state.query,
                onValueChange = onQueryChanged,
                label = stringResource(R.string.chat_catalog_search),
                modifier = Modifier.padding(horizontal = 12.dp).testTag("chatCatalogSearch"),
            )
        }
        if (state.folders.isNotEmpty()) {
            ChatFolderStrip(state.folders, state.selectedFolderId, onFolderSelected)
        }
        if (onRetryFolders != null) {
            TextButton(onClick = onRetryFolders, modifier = Modifier.testTag("chatFoldersRetry")) {
                Text(stringResource(R.string.chat_catalog_folders_retry))
            }
        }
        when (state.status) {
            ChatCatalogStatus.Loading -> if (state.rows.isNotEmpty()) {
                LinearProgressIndicator(Modifier.fillMaxWidth())
            }
            ChatCatalogStatus.Failed -> CatalogRetry(onRetry)
            ChatCatalogStatus.Ready -> Unit
        }
        if (state.rows.isNotEmpty()) {
            key(state.selectedFolderId) {
                LazyColumn(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp)
                        .testTag("chatCatalogRows"),
                    state = rememberLazyListState(),
                    contentPadding = androidx.compose.foundation.layout.PaddingValues(vertical = 12.dp),
                ) {
                    items(state.rows, key = { row -> row.target.listKey() }) { row ->
                        ChatRow(row, onOpen)
                    }
                }
            }
        } else if (state.status != ChatCatalogStatus.Failed) {
            Box(Modifier.weight(1f).fillMaxWidth().padding(20.dp), contentAlignment = Alignment.Center) {
                if (state.status == ChatCatalogStatus.Loading) {
                    CircularProgressIndicator(Modifier.testTag("chatCatalogLoading"))
                } else {
                    val emptyLabel = if (state.query.isBlank()) R.string.chat_catalog_empty
                    else R.string.chat_catalog_no_matches
                    Text(
                        stringResource(emptyLabel),
                        modifier = Modifier.testTag("chatCatalogEmpty"),
                        color = WorkspaceSecondary,
                        style = WorkspaceBody,
                    )
                }
            }
        }
    }
}

@Composable
private fun ChatFolderStrip(
    folders: List<ChatCatalogFolder>,
    selectedId: String?,
    onSelect: (String?) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().selectableGroup().horizontalScroll(rememberScrollState())
            .padding(horizontal = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(24.dp),
    ) {
        for (folder in folders) {
            val selected = folder.id == selectedId
            Box(
                modifier = Modifier.heightIn(min = 48.dp)
                    .testTag("chatFolder-${folder.id.orEmpty()}")
                    .selectable(selected = selected, role = Role.Tab, onClick = { onSelect(folder.id) })
                    .drawBehind {
                        if (selected) {
                            val stroke = 1.dp.toPx()
                            val y = size.height - stroke / 2
                            drawLine(WorkspaceText, Offset(0f, y), Offset(size.width, y), strokeWidth = stroke)
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Row(
                    Modifier.padding(vertical = 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(folder.title, color = if (selected) WorkspaceText else WorkspaceSecondary, style = WorkspaceLabel)
                    if (folder.unreadCount > 0) UnreadBadge(folder.unreadCount, mention = false)
                }
            }
        }
    }
    HorizontalDivider(color = WorkspaceDivider)
}

@Composable
private fun ChatRow(row: ChatCatalogRow, onOpen: (ChatCatalogTarget) -> Unit) {
    val rowShape = RoundedCornerShape(8.dp)
    Row(
        Modifier.fillMaxWidth().heightIn(min = 64.dp).clip(rowShape)
            .testTag("chatRow-${row.target.listKey()}")
            .then(if (row.canOpen) Modifier.clickable(role = Role.Button, onClick = { onOpen(row.target) }) else Modifier)
            .padding(horizontal = 8.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val avatarModifier = Modifier.size(40.dp).clip(CircleShape)
        if (row.avatar != null) {
            Image(row.avatar, contentDescription = null, modifier = avatarModifier, contentScale = ContentScale.Crop)
        } else {
            Box(avatarModifier.background(WorkspaceSurface), contentAlignment = Alignment.Center) {
                Text(row.initials, color = WorkspaceText, style = WorkspaceLabel, maxLines = 1)
            }
        }
        Column(Modifier.weight(1f)) {
            Text(row.title, color = WorkspaceText, style = WorkspaceLabel, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                row.previewAuthor?.let {
                    Text(it, color = WorkspaceAccent, style = WorkspaceCaption, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                row.preview?.let {
                    Text(it, color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                if (row.pinned) {
                    Image(
                        painterResource(R.drawable.chat_pinned),
                        contentDescription = stringResource(R.string.chat_catalog_pinned),
                        modifier = Modifier.size(16.dp),
                    )
                }
                if (row.hasMention || row.unreadCount > 0) UnreadBadge(row.unreadCount, row.hasMention)
            }
            row.lastActivity?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
        }
    }
    HorizontalDivider(Modifier.padding(horizontal = 8.dp), color = WorkspaceDivider)
}

@Composable
internal fun UnreadBadge(count: Int, mention: Boolean) {
    val description = if (mention) stringResource(R.string.chat_catalog_mention)
    else pluralStringResource(R.plurals.chat_catalog_unread, count, count)
    Text(
        text = if (mention) "@" else count.toString(),
        modifier = Modifier.clip(CircleShape).background(Color(0xFFCE0000))
            .padding(horizontal = 6.dp).semantics { contentDescription = description },
        color = WorkspaceText,
        style = WorkspaceCaption,
    )
}

@Composable
private fun CatalogRetry(onRetry: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp).testTag("chatCatalogError"),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(stringResource(R.string.chat_catalog_failed), color = WorkspaceText, style = WorkspaceBody)
        TextButton(onClick = onRetry, modifier = Modifier.testTag("chatCatalogRetry")) {
            Text(stringResource(R.string.chat_catalog_retry))
        }
    }
}

private fun ChatCatalogTarget.listKey(): String = when (this) {
    is ChatCatalogTarget.Direct -> "direct:$chatId"
    is ChatCatalogTarget.Channel -> "channel:$channelId"
    is ChatCatalogTarget.Topic -> "topic:$channelId:$topicId"
}
