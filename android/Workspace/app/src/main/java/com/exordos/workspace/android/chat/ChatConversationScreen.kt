package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText

enum class ChatMessageDelivery { Sending, Confirmed, Failed, Uncertain }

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
) {
    BackHandler(onBack = onBack)
    Column(modifier.fillMaxSize().testTag("chatConversation")) {
        Column(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(bottomStart = 12.dp, bottomEnd = 12.dp))
                .background(WorkspaceSurface),
        ) {
            WorkspaceSectionHeader(state.title, leading = { ChatBackButton(onBack) })
            state.subtitle?.let {
                Text(
                    it,
                    Modifier.align(Alignment.CenterHorizontally).padding(bottom = 8.dp),
                    color = WorkspaceSecondary,
                    style = WorkspaceCaption,
                )
            }
        }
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
                ConversationHistory(state.newestFirst, onLoadEarlier, onRetryMessage, onVisibleMessages)
            }
        }
        commandProblem?.let { Text(it, Modifier.padding(horizontal = 12.dp, vertical = 4.dp), color = WorkspaceError) }
        if (state.composerVisible) ConversationComposer(state.draft, state.canSend, onDraftChanged, onSend)
    }
}

@Composable
private fun ConversationHistory(
    messages: List<ChatHistoryRow>,
    onLoadEarlier: (() -> Unit)?,
    onRetryMessage: ((String) -> Unit)?,
    onVisibleMessages: (Set<String>) -> Unit,
) {
    val listState = rememberLazyListState()
    val currentCallback by rememberUpdatedState(onVisibleMessages)
    LaunchedEffect(listState) {
        snapshotFlow {
            listState.layoutInfo.visibleItemsInfo.mapNotNull { item ->
                (item.key as? String)?.takeIf { it.startsWith("message:") }?.removePrefix("message:")
            }.toSet()
        }.collect { currentCallback(it) }
    }
    LazyColumn(
        Modifier.fillMaxSize().padding(horizontal = 12.dp).testTag("chatHistory"),
        state = listState,
        reverseLayout = true,
        contentPadding = androidx.compose.foundation.layout.PaddingValues(vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.Bottom),
    ) {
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
                is ChatHistoryRow.Message -> MessageBubble(row, onRetryMessage)
            }
        }
        if (onLoadEarlier != null) {
            item(key = "load-earlier") {
                TextButton(onClick = onLoadEarlier, modifier = Modifier.fillMaxWidth().testTag("chatLoadEarlier")) {
                    Text(stringResource(R.string.chat_history_earlier))
                }
            }
        }
    }
}

@Composable
private fun MessageBubble(message: ChatHistoryRow.Message, onRetryMessage: ((String) -> Unit)?) {
    Box(
        Modifier.fillMaxWidth(),
        contentAlignment = if (message.own) Alignment.CenterEnd else Alignment.CenterStart,
    ) {
        Column(
            Modifier.widthIn(max = 308.dp).testTag("chatMessage-${message.id}")
                .clip(RoundedCornerShape(8.dp))
                .background(if (message.own) Color(0xFF493A2B) else WorkspaceSurface)
                .padding(horizontal = 12.dp, vertical = 8.dp),
        ) {
            message.sender?.let { Text(it, color = WorkspaceAccent, style = WorkspaceLabel) }
            Text(message.body, color = WorkspaceText, style = WorkspaceBody)
            Row(
                modifier = Modifier.align(Alignment.End),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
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
        }
    }
}

@Composable
private fun ConversationComposer(
    draft: String,
    canSend: Boolean,
    onDraftChanged: (String) -> Unit,
    onSend: () -> Unit,
) {
    val label = stringResource(R.string.chat_message_placeholder)
    Row(
        Modifier.fillMaxWidth().background(WorkspaceSurface).padding(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BasicTextField(
            value = draft,
            onValueChange = onDraftChanged,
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
            enabled = canSend && draft.isNotBlank(),
            modifier = Modifier.testTag("chatSend").semantics { contentDescription = send },
        ) {
            Text("➤", Modifier.clearAndSetSemantics {}, color = if (canSend && draft.isNotBlank()) WorkspaceAccent else WorkspaceSecondary)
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
