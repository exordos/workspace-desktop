package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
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
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.sp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceDivider
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSearchField
import com.exordos.workspace.android.shell.WorkspaceSecondary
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
    val avatarColor: Color? = null,
    val avatarRevision: String? = null,
)

enum class ChatCatalogStatus { Loading, Ready, Failed }

data class ChatCatalogState(
    val query: String,
    val folders: List<ChatCatalogFolder>,
    val selectedFolderId: String?,
    val status: ChatCatalogStatus,
    val rows: List<ChatCatalogRow>,
    val verticalFolders: Boolean = false,
    val compactRows: Boolean = false,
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
    topics: ChatChannelState? = null,
    onTopicQueryChanged: ((String) -> Unit)? = null,
    onDismissTopics: () -> Unit = {},
    onOpenTopic: (ChatCatalogTarget.Topic) -> Unit = {},
    avatarFor: (@Composable (ChatCatalogRow) -> ImageBitmap?)? = null,
    onChannelDetails: (() -> Unit)? = null,
    onManageTopic: ((ChatTopicRow, ChatTopicMenuAction) -> Unit)? = null,
) {
    BackHandler(enabled = topics != null, onBack = onDismissTopics)
    Column(modifier.fillMaxSize().testTag("chatCatalog")) {
        ChatCatalogHeader(
            title = topics?.title ?: stringResource(R.string.workspace_section_chat),
            summary = topics?.summary,
            onBack = onDismissTopics.takeIf { topics != null },
            onCreate = onCreate,
            onDetails = onChannelDetails.takeIf { topics != null },
        )
        val searchChanged = if (topics == null) onQueryChanged else onTopicQueryChanged
        if (searchChanged != null) {
            WorkspaceSearchField(
                value = topics?.query ?: state.query,
                onValueChange = searchChanged,
                label = stringResource(if (topics == null) R.string.chat_catalog_search else R.string.chat_topics_search),
                modifier = Modifier.padding(horizontal = 12.dp).testTag(if (topics == null) "chatCatalogSearch" else "chatTopicSearch"),
            )
        }
        if (state.folders.isNotEmpty() && !state.verticalFolders) {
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
        Row(Modifier.weight(1f).fillMaxWidth()) {
            if (state.folders.isNotEmpty() && state.verticalFolders) {
                ChatFolderPanel(state.folders, state.selectedFolderId, onFolderSelected)
            }
            ChatCatalogBody(
                state, onOpen, onRetry, topics, onDismissTopics, onOpenTopic, avatarFor, onManageTopic,
                Modifier.weight(1f).fillMaxHeight(),
            )
        }
    }
}

/** Удерживает список и шторку в одной области при любом расположении папок. */
@Composable
private fun ChatCatalogBody(
    state: ChatCatalogState,
    onOpen: (ChatCatalogTarget) -> Unit,
    onRetry: () -> Unit,
    topics: ChatChannelState?,
    onDismissTopics: () -> Unit,
    onOpenTopic: (ChatCatalogTarget.Topic) -> Unit,
    avatarFor: (@Composable (ChatCatalogRow) -> ImageBitmap?)?,
    onManageTopic: ((ChatTopicRow, ChatTopicMenuAction) -> Unit)?,
    modifier: Modifier,
) {
    BoxWithConstraints(modifier.testTag("chatCatalogBody")) {
        val railWidth = minOf(74.dp, maxWidth / 4)
        if (state.rows.isNotEmpty()) {
            key(state.selectedFolderId) {
                val listState = rememberLazyListState()
                val visibleKeys by remember(listState) {
                    derivedStateOf { listState.layoutInfo.visibleItemsInfo.mapTo(HashSet()) { it.key } }
                }
                LazyColumn(
                    modifier = Modifier.fillMaxSize().padding(horizontal = 12.dp).testTag("chatCatalogRows"),
                    state = listState,
                    contentPadding = androidx.compose.foundation.layout.PaddingValues(vertical = 12.dp),
                ) {
                    items(state.rows, key = { row -> row.target.listKey() }) { row ->
                        val selected = (row.target as? ChatCatalogTarget.Channel)?.channelId == topics?.channelId
                        val avatar = row.avatar ?: if (row.target.listKey() in visibleKeys) avatarFor?.invoke(row) else null
                        ChatRow(row, avatar, onOpen, (railWidth - 12.dp).takeIf { topics != null },
                            selected, state.compactRows)
                    }
                }
            }
        } else if (state.status != ChatCatalogStatus.Failed && topics == null) {
            Box(Modifier.fillMaxSize().padding(20.dp), contentAlignment = Alignment.Center) {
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
        ChatTopicDrawer(topics, railWidth, onDismissTopics, onOpenTopic, onRetry, onManageTopic)
    }
}

/** Подпись канала помещается в высоту закрытого заголовка и не сдвигает каталог. */
@Composable
private fun ChatCatalogHeader(
    title: String,
    summary: String?,
    onBack: (() -> Unit)?,
    onCreate: (() -> Unit)?,
    onDetails: (() -> Unit)?,
) {
    val density = LocalDensity.current
    val titleStyle = with(density) {
        val fontLimit = if (summary == null) 44.dp else 28.dp
        val lineLimit = if (summary == null) 52.dp else 30.dp
        WorkspaceLabel.copy(
            fontSize = minOf(16f, fontLimit.toSp().value).sp,
            lineHeight = minOf(if (summary == null) 20f else 18f, lineLimit.toSp().value).sp,
        )
    }
    Box(Modifier.fillMaxWidth().height(56.dp).testTag("chatCatalogHeader").padding(horizontal = 4.dp)) {
        Column(
            Modifier.align(Alignment.Center).padding(horizontal = 48.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                title,
                Modifier.testTag("chatCatalogTitle").semantics { heading() },
                color = WorkspaceText,
                textAlign = TextAlign.Center,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = titleStyle,
            )
            if (summary != null) {
                val summaryStyle = with(density) {
                    WorkspaceCaption.copy(
                        fontSize = minOf(12f, 20.dp.toSp().value).sp,
                        lineHeight = minOf(14f, 22.dp.toSp().value).sp,
                    )
                }
                Text(
                    summary,
                    Modifier.testTag("chatCatalogSummary"),
                    color = WorkspaceSecondary,
                    textAlign = TextAlign.Center,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    style = summaryStyle,
                )
            }
        }
        if (onBack != null) Box(Modifier.align(Alignment.CenterStart)) { ChatBackButton(onBack) }
        if (onDetails != null) {
            val label = stringResource(R.string.chat_details_title)
            IconButton(onClick = onDetails, modifier = Modifier.align(Alignment.CenterEnd)
                .testTag("chatOpenDetails").semantics { contentDescription = label }) {
                Text("⋮", color = WorkspaceSecondary, fontSize = 24.sp)
            }
        } else if (onCreate != null) {
            IconButton(onClick = onCreate, modifier = Modifier.align(Alignment.CenterEnd).testTag("chatCatalogCreate")) {
                Image(
                    painterResource(R.drawable.workspace_compose),
                    contentDescription = stringResource(R.string.chat_catalog_create),
                    modifier = Modifier.size(32.dp),
                )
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
        Modifier.fillMaxWidth().testTag("chatFolderStrip").selectableGroup().horizontalScroll(rememberScrollState())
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
private fun ChatFolderPanel(
    folders: List<ChatCatalogFolder>,
    selectedId: String?,
    onSelect: (String?) -> Unit,
) {
    LazyColumn(
        Modifier.width(88.dp).fillMaxHeight().testTag("chatFolderPanel").selectableGroup()
            .padding(start = 4.dp, top = 12.dp),
    ) {
        items(folders, key = { it.id.orEmpty() }) { folder ->
            val selected = folder.id == selectedId
            Column(
                Modifier.fillMaxWidth().heightIn(min = 48.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(if (selected) WorkspaceSurface else Color.Transparent)
                    .testTag("chatFolder-${folder.id.orEmpty()}")
                    .selectable(selected, role = Role.Tab, onClick = { onSelect(folder.id) })
                    .padding(6.dp),
                verticalArrangement = Arrangement.Center,
            ) {
                Text(folder.title, color = if (selected) WorkspaceText else WorkspaceSecondary,
                    style = WorkspaceLabel, maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (folder.unreadCount > 0) UnreadBadge(folder.unreadCount, mention = false)
            }
        }
    }
}

@Composable
private fun ChatRow(
    row: ChatCatalogRow,
    avatar: ImageBitmap?,
    onOpen: (ChatCatalogTarget) -> Unit,
    exposedWidth: Dp?,
    selected: Boolean,
    compact: Boolean,
) {
    val rowShape = RoundedCornerShape(8.dp)
    val avatarOnly = exposedWidth != null
    val detailsSemantics = if (avatarOnly) Modifier.clearAndSetSemantics {} else Modifier
    Row(
        Modifier.fillMaxWidth().heightIn(min = if (compact) 52.dp else 64.dp).clip(rowShape)
            .testTag("chatRow-${row.target.listKey()}")
            .then(if (row.canOpen && !avatarOnly) Modifier.clickable(role = Role.Button, onClick = { onOpen(row.target) }) else Modifier)
            .drawBehind {
                if (exposedWidth != null && selected) {
                    drawRoundRect(WorkspaceSurface, size = Size(exposedWidth.toPx().coerceAtLeast(0f), size.height), cornerRadius = CornerRadius(8.dp.toPx()))
                }
            }
            .padding(horizontal = 8.dp, vertical = if (compact) 4.dp else 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val avatarAction = if (avatarOnly) {
            val tag = when (val target = row.target) {
                is ChatCatalogTarget.Channel -> "chatTopicChannel-${target.channelId}"
                is ChatCatalogTarget.Direct -> "chatTopicDirect-${target.chatId}"
                is ChatCatalogTarget.Topic -> "chatTopicShortcut-${target.topicId}"
            }
            Modifier.testTag(tag).selectable(selected, enabled = row.canOpen, role = Role.Button, onClick = { onOpen(row.target) })
                .semantics { contentDescription = row.title }
        } else Modifier
        Box(Modifier.size(40.dp).then(avatarAction)) {
            val image = Modifier.fillMaxSize().clip(CircleShape)
            if (avatar != null) {
                Image(avatar, contentDescription = null, modifier = image, contentScale = ContentScale.Crop)
            } else {
                val background = row.avatarColor ?: WorkspaceSurface
                val foreground = if (background.luminance() > 0.175f) Color.Black else Color.White
                Box(image.background(background), contentAlignment = Alignment.Center) {
                    Text(row.initials, color = foreground, style = WorkspaceLabel, maxLines = 1)
                }
            }
            if (avatarOnly && (row.hasMention || row.unreadCount > 0)) {
                Box(Modifier.align(Alignment.BottomEnd)) {
                    UnreadBadge(row.unreadCount, row.hasMention)
                }
            }
        }
        Column(Modifier.weight(1f).padding(start = 4.dp).then(detailsSemantics)) {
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
        Column(modifier = detailsSemantics, horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(4.dp)) {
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
    HorizontalDivider(Modifier.padding(start = exposedWidth ?: 8.dp, end = 8.dp), color = WorkspaceDivider)
}

@Composable
internal fun UnreadBadge(count: Int, mention: Boolean, passive: Boolean = false) {
    val description = if (mention) stringResource(R.string.chat_catalog_mention)
    else pluralStringResource(R.plurals.chat_catalog_unread, count, count)
    Text(
        text = if (mention) "@" else count.toString(),
        modifier = Modifier.clip(CircleShape).background(if (passive && !mention) WorkspaceSurface else Color(0xFFCE0000))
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
