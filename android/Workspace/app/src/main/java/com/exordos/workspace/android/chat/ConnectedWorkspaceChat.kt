package com.exordos.workspace.android.chat

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import com.exordos.workspace.android.R
import com.exordos.workspace.android.auth.WorkspaceTopicDestination
import com.exordos.workspace.android.shell.LocalWorkspaceAppearance
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.readWorkspaceSection
import com.exordos.workspace.android.shell.toProblem
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.ChatCatalogEntry
import uniffi.workspace_android.ChatCatalogSnapshot
import uniffi.workspace_android.ChatCatalogSubscription
import uniffi.workspace_android.ChatCatalogStatus as CoreCatalogStatus
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.WorkspaceProfile
import uniffi.workspace_android.chatCatalogMatches

/** Удерживает один читатель каталога на экран и закрывает нативный handle при уходе. */
@Composable
internal fun ConnectedWorkspaceChat(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    editors: WorkspaceEditingSession,
    topicDestination: WorkspaceTopicDestination? = null,
    onTopicHandled: (Boolean) -> Unit = {},
    onHistoryVisibilityChanged: (Boolean) -> Unit,
) {
    var snapshot by remember { mutableStateOf<ChatCatalogSnapshot?>(null) }
    var avatarSubscription by remember { mutableStateOf<ChatCatalogSubscription?>(null) }
    var problem by remember { mutableStateOf<SectionProblem?>(null) }
    var resubscribe by remember { mutableIntStateOf(0) }
    var channelId by rememberSaveable { mutableStateOf<String?>(null) }
    var historyChannel by rememberSaveable { mutableStateOf<String?>(null) }
    var historyTopic by rememberSaveable { mutableStateOf<String?>(null) }
    var detailsStreamId by rememberSaveable { mutableStateOf<String?>(null) }
    var topicCommand by remember(channelId) { mutableStateOf<Pair<ChatTopicRow, ChatTopicMenuAction>?>(null) }
    var directTitle by rememberSaveable { mutableStateOf<String?>(null) }
    var picker by rememberSaveable { mutableStateOf(false) }
    var catalogQuery by rememberSaveable { mutableStateOf("") }
    var selectedFolder by rememberSaveable { mutableStateOf<String?>(null) }
    var topicQuery by rememberSaveable(channelId) { mutableStateOf("") }
    var lastOpenedTopic by rememberSaveable(channelId) { mutableStateOf<String?>(null) }
    val catalogState = rememberSaveableStateHolder()
    val scope = rememberCoroutineScope()
    val appearance = LocalWorkspaceAppearance.current
    LaunchedEffect(profile, owner, generation, resubscribe, appearance.unreadFirst) {
        problem = null
        val subscription = try {
            profile.subscribeToOrderedChatCatalog(owner, generation, appearance.unreadFirst)
        } catch (error: SectionReadException) {
            problem = error.toProblem()
            return@LaunchedEffect
        }
        try {
            avatarSubscription = subscription
            while (true) {
                val next = subscription.next() ?: break
                ensureActive()
                if (next.owner != owner || next.generation != generation) break
                snapshot = next
            }
            ensureActive()
            snapshot = null
            problem = SectionProblem.Stale
        } finally {
            if (avatarSubscription === subscription) avatarSubscription = null
            subscription.stop()
            subscription.close()
        }
    }

    val rows = snapshot?.rows.orEmpty()
    val channel = rows.firstOrNull { !it.direct && it.id == channelId }
    val historyId = historyChannel
    val topicId = historyTopic
    val historyEntry = rows.firstOrNull { it.id == historyId }
    val selectedTopic = historyEntry?.topics?.firstOrNull { it.id == topicId }
    val historyTitle = historyEntry?.title ?: directTitle
    val detailsEntry = channel?.takeIf { it.id == detailsStreamId }
    val forwardTargets = remember(rows) {
        rows.filter { it.forwardTargetAvailable }.flatMap { entry ->
            if (entry.direct) listOf(ChatForwardTarget(entry.id, null, entry.title, null))
            else entry.topics.filterNot { it.isDone }.map { topic ->
                ChatForwardTarget(entry.id, topic.id, topic.title, entry.title)
            }
        }
    }
    val folders = snapshot?.folders
    val currentFolder = folders?.firstOrNull { it.id == (selectedFolder ?: ALL_CHATS_ID) }
    val ordered = remember(rows, currentFolder) {
        val entries = rows.associateBy { it.id }
        currentFolder?.streamIds?.mapNotNull(entries::get) ?: rows
    }
    LaunchedEffect(folders, selectedFolder) {
        if (selectedFolder != null && folders != null && currentFolder == null) selectedFolder = null
    }
    val filtered = remember(ordered, catalogQuery) {
        ordered.filter { row -> chatCatalogMatches(catalogQuery, row.title) ||
            row.topics.any { chatCatalogMatches(catalogQuery, it.title) } }
    }
    DisposableEffect(historyId != null) {
        onHistoryVisibilityChanged(historyId != null)
        onDispose { onHistoryVisibilityChanged(false) }
    }
    val status = when (snapshot?.status) {
        CoreCatalogStatus.READY -> ChatCatalogStatus.Ready
        CoreCatalogStatus.FAILED -> ChatCatalogStatus.Failed
        CoreCatalogStatus.LOADING, null -> ChatCatalogStatus.Loading
    }
    LaunchedEffect(status, topicDestination, rows, historyId) {
        if (historyId != null) return@LaunchedEffect
        if (topicDestination != null && status == ChatCatalogStatus.Ready) {
            val stream = rows.firstOrNull { !it.direct && it.id == topicDestination.streamId }
            if (stream != null) {
                picker = false
                detailsStreamId = null
                topicCommand = null
                directTitle = null
                channelId = stream.id
                historyChannel = stream.id
                historyTopic = topicDestination.topicId
            }
            onTopicHandled(stream != null)
        } else if (topicDestination != null && status == ChatCatalogStatus.Failed) {
            onTopicHandled(false)
        }
    }

    LaunchedEffect(status, historyEntry, historyId, channel, channelId, detailsStreamId) {
        if (status == ChatCatalogStatus.Ready) {
            if (historyId != null && historyEntry == null && directTitle == null) {
                historyChannel = null
                historyTopic = null
            }
            if (channelId != null && channel == null) channelId = null
            if (detailsStreamId != null && detailsEntry == null) detailsStreamId = null
        }
    }

    fun retry() {
        scope.launch {
            val result = readWorkspaceSection { profile.retryChatCatalog(owner, generation) }
            if (result is SectionRead.Failed) problem = result.problem
        }
    }

    val drawer = channel?.let { current ->
        ChatChannelState(
            title = current.title,
            summary = null,
            channelId = current.id,
            query = topicQuery,
            status = status,
            topics = current.topics.filter { chatCatalogMatches(topicQuery, it.title) }.map { topic ->
                ChatTopicRow(
                    id = topic.id,
                    topic = topic.title,
                    preview = topic.preview,
                    previewAuthor = if (topic.previewAuthorIsOwn) {
                        stringResource(R.string.chat_topic_preview_you)
                    } else topic.previewAuthor,
                    unreadCount = knownUnreadCount(topic.unreadCount),
                    color = topic.color?.let { rgb -> Color((rgb or 0xFF000000u).toInt()) },
                    done = topic.isDone,
                    selected = lastOpenedTopic == topic.id,
                    passiveUnread = topic.activeUnreadCount == 0UL && (topic.passiveUnreadCount ?: 0UL) > 0UL,
                    notificationMode = topic.notificationMode,
                )
            },
        )
    }
    val error = problem
    when {
        error != null -> WorkspaceSectionProblem(
            title = R.string.workspace_section_chat,
            problem = error,
            onRetry = { resubscribe++ },
        )
        picker -> ConnectedDirectChatPicker(
            profile, owner, generation,
            onOpen = { id, title ->
                directTitle = title
                historyChannel = id
                historyTopic = null
                picker = false
            },
            onBack = { picker = false },
        )
        historyId != null && historyEntry?.encrypted == true -> ConnectedProtectedChat(
            session = editors,
            streamId = historyId,
            topicId = topicId,
            title = selectedTopic?.title ?: historyEntry.title,
            onBack = {
                lastOpenedTopic = topicId
                historyChannel = null
                historyTopic = null
                directTitle = null
            },
        )
        historyId != null && historyTitle != null -> ConnectedChatConversation(
            profile = profile,
            owner = owner,
            generation = generation,
            streamId = historyId,
            topicId = topicId,
            editors = editors,
            title = historyTitle,
            subtitle = selectedTopic?.title,
            topicColor = selectedTopic?.color?.let { Color((it or 0xFF000000u).toInt()) },
            peerAvatar = historyEntry?.takeIf { it.direct }?.let {
                chatCatalogAvatar(avatarSubscription, it.toUiRow())
            },
            forwardTargets = forwardTargets,
            authorNames = historyEntry?.topics.orEmpty().mapNotNull { topic ->
                val id = topic.previewAuthorId
                val name = topic.previewAuthor
                if (id != null && !name.isNullOrBlank()) id to name else null
            }.toMap(),
            topicResolved = selectedTopic?.isDone == true,
            onBack = {
                lastOpenedTopic = topicId
                historyChannel = null
                historyTopic = null
                directTitle = null
            },
        )
        detailsEntry != null -> ConnectedChatDetails(
            profile = profile,
            owner = owner,
            generation = generation,
            streamId = detailsEntry.id,
            avatar = chatCatalogAvatar(avatarSubscription, detailsEntry.toUiRow()),
            onBack = { detailsStreamId = null },
        )
        else -> catalogState.SaveableStateProvider("chat-catalog") {
            ChatCatalogScreen(
            state = ChatCatalogState(
                catalogQuery,
                folders.orEmpty().map {
                    val all = it.id == ALL_CHATS_ID
                    ChatCatalogFolder(
                        id = it.id.takeUnless { all },
                        title = if (all) stringResource(R.string.chat_catalog_all) else it.title,
                        unreadCount = knownUnreadCount(it.unreadCount?.toULong()),
                    )
                },
                selectedFolder.takeIf { currentFolder != null },
                status,
                filtered.map { it.toUiRow() },
                verticalFolders = appearance.verticalFolders,
                compactRows = appearance.compactRows,
            ),
            onQueryChanged = { catalogQuery = it },
            onFolderSelected = {
                channelId = null
                selectedFolder = it
            },
            onOpen = { target ->
                when (target) {
                    is ChatCatalogTarget.Channel -> channelId = target.channelId
                    is ChatCatalogTarget.Direct -> {
                        channelId = null
                        historyChannel = target.chatId
                        historyTopic = null
                    }
                    is ChatCatalogTarget.Topic -> {
                        historyChannel = target.channelId
                        historyTopic = target.topicId
                    }
                }
            },
            onCreate = if (channel == null) {
                { picker = true }
            } else null,
            onRetry = ::retry,
            onRetryFolders = if (snapshot?.folderRefreshFailed == true) {
                {
                    scope.launch {
                        val result = readWorkspaceSection { profile.retryChatFolders(owner, generation) }
                        if (result is SectionRead.Failed) problem = result.problem
                    }
                }
            } else null,
            topics = drawer,
            onTopicQueryChanged = { topicQuery = it },
            onDismissTopics = { channelId = null },
            onChannelDetails = { detailsStreamId = channel?.id },
            onManageTopic = { row, action -> topicCommand = row to action },
            onOpenTopic = {
                directTitle = null
                historyChannel = it.channelId
                historyTopic = it.topicId
            },
            avatarFor = { row -> chatCatalogAvatar(avatarSubscription, row) },
            )
        }
    }
    val command = topicCommand
    if (channel != null && command != null && channel.topics.any { it.id == command.first.id }) {
        ConnectedChatTopicCommand(
            profile, owner, generation, channel.id, command.first, command.second,
            onClose = { topicCommand = null },
        )
    }
}

private const val ALL_CHATS_ID = "00000000-0000-0000-0000-000000000000"

private fun ChatCatalogEntry.toUiRow(): ChatCatalogRow = ChatCatalogRow(
    target = if (direct) ChatCatalogTarget.Direct(id) else ChatCatalogTarget.Channel(id),
    title = title,
    initials = chatInitials(title),
    unreadCount = knownUnreadCount(unreadCount),
    avatarColor = color?.let { rgb -> Color((rgb or 0xFF000000u).toInt()) },
    avatarRevision = avatarRevision,
)

private fun chatInitials(title: String): String =
    title.split(' ').asSequence().filter { it.isNotBlank() }.take(2)
        .joinToString("") { word -> word.take(1).uppercase() }

private fun knownUnreadCount(count: ULong?): Int =
    count?.coerceAtMost(Int.MAX_VALUE.toULong())?.toInt() ?: 0
