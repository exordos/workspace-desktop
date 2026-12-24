package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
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
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.canPreviewWorkspaceAttachment

enum class ChatMessageDelivery { Sending, Confirmed, Failed, Uncertain }

enum class ChatMessageAction(@param:StringRes val label: Int) {
    Reply(R.string.chat_message_reply),
    React(R.string.chat_message_react),
    Forward(R.string.chat_message_forward),
    Star(R.string.chat_message_star),
    Unstar(R.string.chat_message_unstar),
    Edit(R.string.chat_message_edit),
    Delete(R.string.chat_message_delete),
}

data class ChatReactionUi(val emoji: String, val glyph: String, val count: UInt, val own: Boolean)

data class ChatQuoteUi(val author: String?, val excerpt: String?)

data class ChatForwardUi(val author: String?, val source: String?, val body: String?)

data class ChatComposeContext(val action: ChatMessageAction, val preview: String)

sealed interface ChatHistoryRow {
    val key: String

    data class DateDivider(val id: String, val label: String) : ChatHistoryRow {
        override val key: String = "date:$id"
    }

    data class Message(
        val id: String,
        val sender: String?,
        val body: String,
        val timeLabel: String?,
        val own: Boolean,
        val delivery: ChatMessageDelivery? = null,
        val reactions: List<ChatReactionUi> = emptyList(),
        val quotes: List<ChatQuoteUi> = emptyList(),
        val attachments: List<uniffi.workspace_android.WorkspaceAttachmentInfo> = emptyList(),
        val forwards: List<ChatForwardUi> = emptyList(),
        val starred: Boolean = false,
        val callId: String? = null,
        val stickerId: String? = null,
        val poll: uniffi.workspace_android.ChatPoll? = null,
        val renderFormatting: Boolean = false,
    ) : ChatHistoryRow {
        override val key: String = "message:$id"
    }
}

data class ChatConversationState(
    val title: String,
    val subtitle: String?,
    val status: ChatCatalogStatus,
    val newestFirst: List<ChatHistoryRow>,
    val draft: String,
    val canSend: Boolean,
    val composerVisible: Boolean = true,
    val topicColor: Color? = null,
    val protectedMode: Boolean = false,
    val formattingAvailable: Boolean = false,
)

/** История и черновик из текущего показа. Сеть и правила чтения принадлежат Core. */
@Composable
fun ChatConversationScreen(
    state: ChatConversationState,
    onBack: () -> Unit,
    onDraftChanged: (String) -> Unit,
    onSend: () -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    onLoadEarlier: (() -> Unit)? = null,
    onRetryMessage: ((String) -> Unit)? = null,
    onVisibleMessages: (Set<String>) -> Unit = {},
    commandProblem: String? = null,
    commandNotice: String? = null,
    actions: Map<String, Set<ChatMessageAction>> = emptyMap(),
    onMessageAction: ((String, ChatMessageAction) -> Unit)? = null,
    composerContext: ChatComposeContext? = null,
    onCancelComposerContext: (() -> Unit)? = null,
    onReaction: ((String, String) -> Unit)? = null,
    preparedFiles: List<ChatAttachmentPreview> = emptyList(),
    onAttach: (() -> Unit)? = null,
    onRemoveAttachment: ((String) -> Unit)? = null,
    onSaveAttachment: ((String, uniffi.workspace_android.WorkspaceAttachmentInfo) -> Unit)? = null,
    onCancelAttachmentSave: (() -> Unit)? = null,
    onPeerDetails: (() -> Unit)? = null,
    onCalls: (() -> Unit)? = null,
    onCall: ((String) -> Unit)? = null,
    callStatuses: Map<String, WorkspaceCallStatusUi> = emptyMap(),
    onCallRetry: ((String) -> Unit)? = null,
    onPreviewAttachment: ((String, uniffi.workspace_android.WorkspaceAttachmentInfo) -> Unit)? = null,
    onLoadLater: (() -> Unit)? = null,
    onFindUnread: (() -> Unit)? = null,
    historyActionBusy: Boolean = false,
    unreadBoundary: String? = null,
    jumpToUnread: String? = null,
    onUnreadPositioned: (String, Set<String>) -> Unit = { _, _ -> },
    onAddSticker: (() -> Unit)? = null,
    onAddPoll: (() -> Unit)? = null,
    loadSticker: (suspend (String) -> uniffi.workspace_android.ChatStickerImage)? = null,
    onPollVote: ((ChatPollOptionTarget) -> Unit)? = null,
    onPollVoters: ((ChatPollOptionTarget) -> Unit)? = null,
) {
    BackHandler(onBack = onBack)
    Column(modifier.fillMaxSize().testTag("chatConversation")) {
        ChatConversationHeading(state, onBack, onPeerDetails, onCalls, onFindUnread, historyActionBusy)
        if (state.status == ChatCatalogStatus.Failed) {
            TextButton(onClick = onRetry, modifier = Modifier.fillMaxWidth().testTag("chatHistoryRetry")) {
                Text(stringResource(R.string.chat_history_failed))
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            if (state.newestFirst.isEmpty() && state.status == ChatCatalogStatus.Loading) {
                CircularProgressIndicator(Modifier.align(Alignment.Center))
            } else if (state.newestFirst.isEmpty() && state.status == ChatCatalogStatus.Ready) {
                Text(
                    stringResource(R.string.chat_history_empty),
                    Modifier.align(Alignment.Center),
                    color = WorkspaceSecondary,
                    style = WorkspaceBody,
                )
            } else {
                ConversationHistory(
                    state.newestFirst, onLoadEarlier, onRetryMessage, onVisibleMessages,
                    actions, onMessageAction, onReaction, onSaveAttachment, onCall, callStatuses, onCallRetry,
                    onPreviewAttachment,
                    onLoadLater, historyActionBusy, unreadBoundary, jumpToUnread, onUnreadPositioned,
                    loadSticker, onPollVote, onPollVoters,
                )
            }
        }
        commandNotice?.let {
            Text(
                it, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = WorkspaceSecondary, style = WorkspaceCaption,
            )
        }
        commandProblem?.let {
            Text(
                it,
                Modifier.padding(horizontal = 12.dp, vertical = 4.dp)
                    .semantics { liveRegion = LiveRegionMode.Polite },
                color = WorkspaceError,
            )
        }
        if (composerContext != null) {
            Row(
                Modifier.fillMaxWidth().background(WorkspaceSurface).padding(start = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
                    Text(stringResource(composerContext.action.label), color = WorkspaceAccent, style = WorkspaceLabel)
                    Text(
                        composerContext.preview,
                        color = WorkspaceSecondary,
                        style = WorkspaceCaption,
                        maxLines = 2,
                        overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                    )
                }
                if (onCancelComposerContext != null) {
                    TextButton(onClick = onCancelComposerContext, modifier = Modifier.testTag("chatCancelComposerAction")) {
                        Text(stringResource(R.string.chat_message_cancel))
                    }
                }
            }
        }
        if (onCancelAttachmentSave != null) {
            TextButton(onClick = onCancelAttachmentSave, modifier = Modifier.testTag("chatCancelFileSave")) {
                Text(stringResource(R.string.chat_attachment_cancel))
            }
        }
        if (state.composerVisible) {
            if (preparedFiles.isNotEmpty()) ChatAttachmentTray(preparedFiles, onRemoveAttachment)
            ConversationComposer(
                state.draft, state.canSend, onDraftChanged, onSend, onAttach, preparedFiles.isNotEmpty(),
                state.formattingAvailable, onAddSticker, onAddPoll,
            )
        }
    }
}

/** Удерживает название и тему рядом с кнопкой возврата при любой длине текста. */
@Composable
private fun ChatConversationHeading(
    state: ChatConversationState,
    onBack: () -> Unit,
    onPeerDetails: (() -> Unit)?,
    onCalls: (() -> Unit)?,
    onFindUnread: (() -> Unit)?,
    historyActionBusy: Boolean,
) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp)
            .clip(RoundedCornerShape(bottomStart = 12.dp, bottomEnd = 12.dp))
            .background(WorkspaceSurface).testTag("chatConversationHeading"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        ChatBackButton(onBack)
        Column(Modifier.weight(1f).padding(top = 8.dp, bottom = 8.dp, end = 12.dp)) {
            Text(
                state.title,
                modifier = Modifier.testTag("chatConversationTitle").semantics { heading() },
                color = WorkspaceText,
                style = WorkspaceLabel,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            state.subtitle?.let { subtitle ->
                if (state.protectedMode) {
                    Text(
                        subtitle,
                        modifier = Modifier.testTag("chatProtectedLabel"),
                        color = WorkspaceAccent,
                        style = WorkspaceCaption,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                } else {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(Modifier.size(2.dp, 12.dp).clip(CircleShape).background(state.topicColor ?: WorkspaceAccent))
                        Text(
                            "# $subtitle",
                            modifier = Modifier.testTag("chatConversationTopic"),
                            color = WorkspaceSecondary,
                            style = WorkspaceCaption,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
        if (onFindUnread != null) {
            val label = stringResource(R.string.chat_unread_go_to)
            IconButton(
                onClick = onFindUnread,
                enabled = !historyActionBusy,
                modifier = Modifier.testTag("chatFindUnread").semantics { contentDescription = label },
            ) { Text("↓", color = WorkspaceSecondary) }
        }
        if (onPeerDetails != null) {
            val label = stringResource(R.string.chat_details_peer)
            IconButton(
                onClick = onPeerDetails,
                modifier = Modifier.testTag("chatOpenPeerDetails").semantics { contentDescription = label },
            ) { Text("⋮", color = WorkspaceSecondary) }
        }
        if (onCalls != null) WorkspaceCallButton(onCalls)
    }
}

@Composable
private fun ConversationHistory(
    messages: List<ChatHistoryRow>,
    onLoadEarlier: (() -> Unit)?,
    onRetryMessage: ((String) -> Unit)?,
    onVisibleMessages: (Set<String>) -> Unit,
    actions: Map<String, Set<ChatMessageAction>>,
    onMessageAction: ((String, ChatMessageAction) -> Unit)?,
    onReaction: ((String, String) -> Unit)?,
    onSaveAttachment: ((String, uniffi.workspace_android.WorkspaceAttachmentInfo) -> Unit)?,
    onCall: ((String) -> Unit)?,
    callStatuses: Map<String, WorkspaceCallStatusUi>,
    onCallRetry: ((String) -> Unit)?,
    onPreviewAttachment: ((String, uniffi.workspace_android.WorkspaceAttachmentInfo) -> Unit)?,
    onLoadLater: (() -> Unit)?,
    historyActionBusy: Boolean,
    unreadBoundary: String?,
    jumpToUnread: String?,
    onUnreadPositioned: (String, Set<String>) -> Unit,
    loadSticker: (suspend (String) -> uniffi.workspace_android.ChatStickerImage)?,
    onPollVote: ((ChatPollOptionTarget) -> Unit)?,
    onPollVoters: ((ChatPollOptionTarget) -> Unit)?,
) {
    val listState = rememberLazyListState()
    val currentCallback by rememberUpdatedState(onVisibleMessages)
    val positioned by rememberUpdatedState(onUnreadPositioned)
    LaunchedEffect(listState) {
        snapshotFlow { visibleChatMessages(listState.layoutInfo) }.collect { currentCallback(it) }
    }
    LaunchedEffect(jumpToUnread, messages, onLoadLater != null) {
        if (jumpToUnread != null) {
            val index = messages.indexOfFirst { it is ChatHistoryRow.Message && it.id == jumpToUnread }
            if (index >= 0) {
                listState.scrollToItem(index + if (onLoadLater == null) 0 else 1)
                positioned(jumpToUnread, visibleChatMessages(listState.layoutInfo))
            }
        }
    }
    LazyColumn(
        Modifier.fillMaxSize().padding(horizontal = 12.dp).testTag("chatHistory"),
        state = listState,
        reverseLayout = true,
        contentPadding = androidx.compose.foundation.layout.PaddingValues(vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.Bottom),
    ) {
        if (onLoadLater != null) {
            item(key = "load-later") {
                TextButton(onClick = onLoadLater, enabled = !historyActionBusy,
                    modifier = Modifier.fillMaxWidth().testTag("chatLoadLater")) {
                    Text(stringResource(R.string.chat_history_later))
                }
            }
        }
        items(messages, key = { it.key }) { row ->
            when (row) {
                is ChatHistoryRow.DateDivider -> Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                    Text(
                        row.label,
                        Modifier.clip(CircleShape).background(WorkspaceSurface).padding(horizontal = 8.dp, vertical = 2.dp),
                        color = WorkspaceSecondary,
                        style = WorkspaceCaption,
                    )
                }
                is ChatHistoryRow.Message -> Column {
                    if (row.id == unreadBoundary) {
                        Text(
                            stringResource(R.string.chat_unread_divider),
                            Modifier.align(Alignment.CenterHorizontally).testTag("chatUnreadBoundary"),
                            color = WorkspaceAccent,
                            style = WorkspaceCaption,
                        )
                    }
                    val callId = row.callId
                    if (callId == null) {
                        MessageBubble(
                            row, onRetryMessage, actions[row.id].orEmpty(), onMessageAction, onReaction,
                            onSaveAttachment, onPreviewAttachment, loadSticker, onPollVote, onPollVoters,
                        )
                    } else {
                        WorkspaceCallCard(
                            row.timeLabel,
                            callStatuses[callId] ?: WorkspaceCallStatusUi.Checking.takeIf { onCall != null },
                            onCall?.let { open -> { open(callId) } },
                            onCallRetry?.let { retry -> { retry(callId) } },
                        )
                    }
                }
            }
        }
        if (onLoadEarlier != null) {
            item(key = "load-earlier") {
                TextButton(onClick = onLoadEarlier, enabled = !historyActionBusy,
                    modifier = Modifier.fillMaxWidth().testTag("chatLoadEarlier")) {
                    Text(stringResource(R.string.chat_history_earlier))
                }
            }
        }
    }
}

/** Передаёт Core только сообщения, видимые в текущем измеренном окне списка. */
private fun visibleChatMessages(layout: androidx.compose.foundation.lazy.LazyListLayoutInfo): Set<String> =
    layout.visibleItemsInfo.asSequence().filter { item ->
        isChatMessageVisible(item.offset, item.size, layout.viewportStartOffset, layout.viewportEndOffset)
    }.mapNotNull { item ->
        (item.key as? String)?.takeIf { it.startsWith("message:") }?.removePrefix("message:")
    }.toSet()

/** Учитывает часть пузыря в области просмотра, включая пузырь выше самого экрана. */
internal fun isChatMessageVisible(offset: Int, size: Int, viewportStart: Int, viewportEnd: Int): Boolean {
    val required = minOf(size, viewportEnd - viewportStart)
    if (required <= 0) return false
    val intersection = minOf(offset + size, viewportEnd) - maxOf(offset, viewportStart)
    return intersection >= (required + 1) / 2
}

@Composable
private fun MessageBubble(
    message: ChatHistoryRow.Message,
    onRetryMessage: ((String) -> Unit)?,
    actions: Set<ChatMessageAction>,
    onMessageAction: ((String, ChatMessageAction) -> Unit)?,
    onReaction: ((String, String) -> Unit)?,
    onSaveAttachment: ((String, uniffi.workspace_android.WorkspaceAttachmentInfo) -> Unit)?,
    onPreviewAttachment: ((String, uniffi.workspace_android.WorkspaceAttachmentInfo) -> Unit)?,
    loadSticker: (suspend (String) -> uniffi.workspace_android.ChatStickerImage)?,
    onPollVote: ((ChatPollOptionTarget) -> Unit)?,
    onPollVoters: ((ChatPollOptionTarget) -> Unit)?,
) {
    var menu by remember(message.id) { mutableStateOf(false) }
    var confirmDelete by remember(message.id) { mutableStateOf(false) }
    val showActions = actions.isNotEmpty() && onMessageAction != null
    val starredLabel = stringResource(R.string.chat_message_starred)
    Box(
        Modifier.fillMaxWidth(),
        contentAlignment = if (message.own) Alignment.CenterEnd else Alignment.CenterStart,
    ) {
        Column(
            Modifier.widthIn(max = 308.dp).testTag("chatMessage-${message.id}")
                .clip(RoundedCornerShape(8.dp))
                .background(if (message.own) Color(0xFF493A2B) else WorkspaceSurface)
                .then(if (showActions) Modifier.combinedClickable(
                    onClick = { menu = true },
                    onClickLabel = stringResource(R.string.chat_message_actions),
                    onLongClick = { menu = true },
                    onLongClickLabel = stringResource(R.string.chat_message_actions),
                ) else Modifier)
                .padding(horizontal = 12.dp, vertical = 8.dp),
        ) {
            message.sender?.let { Text(it, color = WorkspaceAccent, style = WorkspaceLabel) }
            for (quote in message.quotes) {
                Column(
                    Modifier.padding(bottom = 4.dp).testTag("chatQuote-${message.id}")
                        .background(WorkspaceBackground, RoundedCornerShape(6.dp))
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                ) {
                    val caption = quote.author ?: stringResource(
                        if (quote.excerpt == null) R.string.chat_quote_unavailable else R.string.chat_message_reply,
                    )
                    Text(caption, color = WorkspaceAccent, style = WorkspaceLabel, maxLines = 1)
                    quote.excerpt?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 2) }
                }
            }
            for (forward in message.forwards) {
                Column(
                    Modifier.padding(bottom = 4.dp).testTag("chatForward-${message.id}")
                        .background(WorkspaceBackground, RoundedCornerShape(6.dp))
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                ) {
                    Text(stringResource(R.string.chat_forward_card), color = WorkspaceAccent, style = WorkspaceLabel)
                    forward.author?.let { Text(it, color = WorkspaceText, style = WorkspaceLabel) }
                    forward.source?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
                    Text(
                        forward.body ?: stringResource(R.string.chat_forward_unavailable),
                        color = WorkspaceText,
                        style = WorkspaceBody,
                    )
                }
            }
            val saveAttachment = when (message.delivery) {
                null, ChatMessageDelivery.Confirmed -> onSaveAttachment
                else -> null
            }
            val previewAttachment = when (message.delivery) {
                null, ChatMessageDelivery.Confirmed -> onPreviewAttachment
                else -> null
            }
            for (file in message.attachments) {
                ChatMessageAttachment(
                    file, saveAttachment?.let { save -> { save(message.id, file) } },
                    onPreview = previewAttachment?.takeIf { canPreviewWorkspaceAttachment(file) }
                        ?.let { preview -> { preview(message.id, file) } },
                )
            }
            when {
                message.stickerId != null && loadSticker != null -> ChatStickerArt(
                    message.stickerId, stringResource(R.string.chat_sticker), loadSticker, Modifier.size(112.dp),
                )
                message.poll != null -> ChatPollCard(message.id, message.poll, onPollVote, onPollVoters)
                message.body.isNotEmpty() && message.renderFormatting -> {
                    val styled = remember(message.body) { styledChatMessage(message.body) }
                    Text(styled, color = WorkspaceText, style = WorkspaceBody)
                }
                message.body.isNotEmpty() -> Text(message.body, color = WorkspaceText, style = WorkspaceBody)
            }
            Row(
                modifier = Modifier.align(Alignment.End),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (message.starred) Text(
                    "★",
                    modifier = Modifier.semantics { contentDescription = starredLabel },
                    color = WorkspaceAccent,
                )
                message.timeLabel?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
                val delivery = when (message.delivery) {
                    ChatMessageDelivery.Sending -> R.string.chat_message_sending
                    ChatMessageDelivery.Confirmed -> R.string.chat_message_sent
                    ChatMessageDelivery.Failed -> R.string.chat_message_not_sent
                    ChatMessageDelivery.Uncertain -> R.string.chat_message_uncertain
                    null -> null
                }
                delivery?.let { Text(stringResource(it), color = WorkspaceSecondary, style = WorkspaceCaption) }
            }
            if (message.delivery == ChatMessageDelivery.Failed && onRetryMessage != null) {
                TextButton(onClick = { onRetryMessage(message.id) }, modifier = Modifier.align(Alignment.End)) {
                    Text(stringResource(R.string.chat_catalog_retry))
                }
            }
            if (message.reactions.isNotEmpty()) {
                Row(
                    Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    for (reaction in message.reactions) {
                        val label = "${reaction.glyph} ${reaction.count}"
                        if (onReaction != null && ChatMessageAction.React in actions) {
                            TextButton(
                                onClick = { onReaction(message.id, reaction.emoji) },
                                modifier = Modifier.testTag("chatReaction-${message.id}-${reaction.emoji}"),
                            ) { Text(label, color = if (reaction.own) WorkspaceAccent else WorkspaceText) }
                        } else {
                            Text(label, color = WorkspaceSecondary, style = WorkspaceCaption)
                        }
                    }
                }
            }
        }
        DropdownMenu(expanded = menu && showActions, onDismissRequest = { menu = false }) {
            for (action in ChatMessageAction.entries.filter { it in actions }) {
                DropdownMenuItem(
                    text = { Text(stringResource(action.label)) },
                    modifier = Modifier.testTag("chatAction-${action.name}"),
                    onClick = {
                        menu = false
                        if (action == ChatMessageAction.Delete) confirmDelete = true
                        else onMessageAction?.invoke(message.id, action)
                    },
                )
            }
        }
    }
    if (confirmDelete && ChatMessageAction.Delete in actions && onMessageAction != null) {
        AlertDialog(
            onDismissRequest = { confirmDelete = false },
            title = { Text(stringResource(R.string.chat_message_delete_confirmation)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirmDelete = false
                        onMessageAction(message.id, ChatMessageAction.Delete)
                    },
                    modifier = Modifier.testTag("chatConfirmDelete"),
                ) { Text(stringResource(R.string.chat_message_delete), color = WorkspaceError) }
            },
            dismissButton = {
                TextButton(onClick = { confirmDelete = false }) { Text(stringResource(R.string.chat_message_cancel)) }
            },
        )
    }
}

@Composable
private fun ConversationComposer(
    draft: String,
    canSend: Boolean,
    onDraftChanged: (String) -> Unit,
    onSend: () -> Unit,
    onAttach: (() -> Unit)?,
    hasFiles: Boolean,
    formattingAvailable: Boolean,
    onAddSticker: (() -> Unit)?,
    onAddPoll: (() -> Unit)?,
) {
    val label = stringResource(R.string.chat_message_placeholder)
    var field by remember {
        mutableStateOf(TextFieldValue(draft, TextRange(draft.length)))
    }
    var formatError by remember { mutableStateOf(false) }
    val current = if (field.text == draft) field else TextFieldValue(draft, TextRange(draft.length))
    SideEffect { if (field.text != draft) field = current }
    if (formattingAvailable && !current.selection.collapsed) {
        ChatFormattingBar { style ->
            try {
                val formatted = formatChatInput(current, style)
                field = formatted
                onDraftChanged(formatted.text)
                formatError = false
            } catch (_: uniffi.workspace_android.SectionWriteException) {
                formatError = true
            }
        }
    }
    if (formatError) {
        Text(
            stringResource(R.string.chat_format_failed),
            Modifier.padding(horizontal = 12.dp).semantics { liveRegion = LiveRegionMode.Polite },
            color = WorkspaceError,
        )
    }
    Row(
        Modifier.fillMaxWidth().background(WorkspaceSurface).padding(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (onAttach != null) {
            val attach = stringResource(R.string.chat_attachment_add)
            IconButton(onClick = onAttach, modifier = Modifier.testTag("chatAttach")
                .semantics { contentDescription = attach }) { Text("📎︎", color = WorkspaceSecondary) }
        }
        if (onAddSticker != null || onAddPoll != null) ChatComposerActions(onAddSticker, onAddPoll)
        BasicTextField(
            value = current,
            onValueChange = { edited ->
                field = edited
                if (edited.text != draft) onDraftChanged(edited.text)
                formatError = false
            },
            modifier = Modifier.weight(1f).testTag("chatComposer").semantics { contentDescription = label },
            textStyle = WorkspaceBody.copy(color = WorkspaceText),
            cursorBrush = SolidColor(WorkspaceAccent),
            maxLines = 5,
            decorationBox = { input ->
                Box(
                    Modifier.fillMaxWidth().heightIn(min = 40.dp).clip(RoundedCornerShape(8.dp))
                        .background(WorkspaceBackground).padding(horizontal = 12.dp, vertical = 8.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    if (draft.isEmpty()) {
                        Text(label, Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary, style = WorkspaceBody)
                    }
                    input()
                }
            },
        )
        val send = stringResource(R.string.chat_message_send)
        IconButton(
            onClick = onSend,
            enabled = canSend && (draft.isNotBlank() || hasFiles),
            modifier = Modifier.testTag("chatSend").semantics { contentDescription = send },
        ) {
            Text("➤", Modifier.clearAndSetSemantics {}, color = if (canSend && (draft.isNotBlank() || hasFiles)) WorkspaceAccent else WorkspaceSecondary)
        }
    }
}

@Composable
internal fun ChatBackButton(onBack: () -> Unit) {
    val label = stringResource(R.string.chat_back)
    IconButton(onClick = onBack, modifier = Modifier.testTag("chatBack").semantics { contentDescription = label }) {
        Text("‹", Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary, style = WorkspaceLabel)
    }
}

/** Собирает доступные дополнительные действия редактора в одной кнопке. */
@Composable
private fun ChatComposerActions(onAddSticker: (() -> Unit)?, onAddPoll: (() -> Unit)?) {
    var expanded by remember { mutableStateOf(false) }
    val label = stringResource(R.string.chat_composer_actions)
    Box {
        IconButton(onClick = { expanded = true }, modifier = Modifier.testTag("chatComposerActions")
            .semantics { contentDescription = label }) {
            Text("⋯", Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary)
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            if (onAddSticker != null) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_stickers)) },
                    modifier = Modifier.testTag("chatOpenStickers"),
                    onClick = {
                        expanded = false
                        onAddSticker()
                    },
                )
            }
            if (onAddPoll != null) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.chat_poll_create)) },
                    modifier = Modifier.testTag("chatCreatePoll"),
                    onClick = {
                        expanded = false
                        onAddPoll()
                    },
                )
            }
        }
    }
}
