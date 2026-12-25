package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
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
import uniffi.workspace_android.ChatReactionOption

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

data class ChatComposeContext(val action: ChatMessageAction, val preview: String, val author: String? = null)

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
        val authorId: String? = null,
        val avatar: ImageBitmap? = null,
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
    val topicResolved: Boolean = false,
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
    quickReactions: List<ChatReactionOption> = emptyList(),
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
                    actions, onMessageAction, onReaction, quickReactions, onSaveAttachment, onCall, callStatuses, onCallRetry,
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
        if (onCancelAttachmentSave != null) {
            TextButton(onClick = onCancelAttachmentSave, modifier = Modifier.testTag("chatCancelFileSave")) {
                Text(stringResource(R.string.chat_attachment_cancel))
            }
        }
        if (state.composerVisible) {
            ConversationComposer(
                state.draft, state.canSend, onDraftChanged, onSend, onAttach, preparedFiles,
                onRemoveAttachment, composerContext, onCancelComposerContext, state.formattingAvailable,
                onAddSticker, onAddPoll,
            )
        } else if (state.topicResolved) {
            HorizontalDivider(color = WorkspaceSurface)
            Text(
                stringResource(R.string.chat_conversation_resolved),
                Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp).testTag("chatResolvedTopic"),
                color = WorkspaceSecondary,
                style = WorkspaceBody,
                textAlign = TextAlign.Center,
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
                            textDecoration = TextDecoration.LineThrough.takeIf { state.topicResolved },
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
    quickReactions: List<ChatReactionOption>,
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
        verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.Bottom),
    ) {
        if (onLoadLater != null) {
            item(key = "load-later") {
                TextButton(onClick = onLoadLater, enabled = !historyActionBusy,
                    modifier = Modifier.fillMaxWidth().testTag("chatLoadLater")) {
                    Text(stringResource(R.string.chat_history_later))
                }
            }
        }
        itemsIndexed(messages, key = { _, row -> row.key }) { index, row ->
            when (row) {
                is ChatHistoryRow.DateDivider -> Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                    Text(
                        row.label,
                        Modifier.clip(CircleShape).background(Color(0xFF373737))
                            .border(1.dp, WorkspaceText.copy(alpha = 0.10f), CircleShape)
                            .padding(horizontal = 12.dp, vertical = 3.dp).testTag("chatDate-${row.id}"),
                        color = WorkspaceSecondary,
                        style = WorkspaceCaption,
                    )
                }
                is ChatHistoryRow.Message -> {
                    val followsAuthor = row.id != unreadBoundary && row.sharesBubbleGroup(messages.getOrNull(index + 1))
                    val nextMessage = messages.getOrNull(index - 1) as? ChatHistoryRow.Message
                    val endsGroup = nextMessage == null || nextMessage.id == unreadBoundary || !row.sharesBubbleGroup(nextMessage)
                    Column(Modifier.padding(top = if (followsAuthor) 0.dp else 8.dp)) {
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
                                row, followsAuthor, endsGroup, onRetryMessage, actions[row.id].orEmpty(), onMessageAction,
                                onReaction, quickReactions,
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

/** Сравнивает соседние обычные сообщения по подтверждённому автору. */
private fun ChatHistoryRow.Message.sharesBubbleGroup(other: ChatHistoryRow?): Boolean {
    if (other !is ChatHistoryRow.Message || callId != null || other.callId != null || own != other.own) return false
    val isDelivered = delivery == null || delivery == ChatMessageDelivery.Confirmed
    val otherIsDelivered = other.delivery == null || other.delivery == ChatMessageDelivery.Confirmed
    return isDelivered && otherIsDelivered && (own || (authorId != null && authorId == other.authorId))
}

@Composable
internal fun ChatBackButton(onBack: () -> Unit) {
    val label = stringResource(R.string.chat_back)
    IconButton(onClick = onBack, modifier = Modifier.testTag("chatBack").semantics { contentDescription = label }) {
        Text("‹", Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary, style = WorkspaceLabel)
    }
}
