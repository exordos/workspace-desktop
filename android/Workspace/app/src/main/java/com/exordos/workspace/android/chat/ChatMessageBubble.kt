package com.exordos.workspace.android.chat

import android.icu.text.BreakIterator
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.layout.LastBaseline
import androidx.compose.ui.layout.SubcomposeLayout
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.layout.AlignmentLine
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSelected
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.canPreviewWorkspaceAttachment
import uniffi.workspace_android.ChatReactionOption
import uniffi.workspace_android.ChatStickerImage
import uniffi.workspace_android.WorkspaceAttachmentInfo
import kotlin.math.ceil

private val ChatOwnBubble = Color(0xFF47382B)
private val ChatMessageTime = WorkspaceBody.copy(lineHeight = 16.sp)
private val ChatAuthorColors = listOf(Color(0xFFFFCC00), Color(0xFFF458D2), Color(0xFF69B5FF), Color(0xFF62D69F))

/** Рисует сообщение, его метаданные и доступные действия. */
@Composable
internal fun MessageBubble(
    message: ChatHistoryRow.Message,
    followsAuthor: Boolean,
    endsGroup: Boolean,
    onRetryMessage: ((String) -> Unit)?,
    actions: Set<ChatMessageAction>,
    onMessageAction: ((String, ChatMessageAction) -> Unit)?,
    onReaction: ((String, String) -> Unit)?,
    quickReactions: List<ChatReactionOption>,
    onSaveAttachment: ((String, WorkspaceAttachmentInfo) -> Unit)?,
    onPreviewAttachment: ((String, WorkspaceAttachmentInfo) -> Unit)?,
    loadSticker: (suspend (String) -> ChatStickerImage)?,
    onPollVote: ((ChatPollOptionTarget) -> Unit)?,
    onPollVoters: ((ChatPollOptionTarget) -> Unit)?,
) {
    var menu by remember(message.id) { mutableStateOf(false) }
    var confirmDelete by remember(message.id) { mutableStateOf(false) }
    val showActions = actions.isNotEmpty() && onMessageAction != null
    val canReact = onReaction != null && ChatMessageAction.React in actions
    val fill = if (message.own) ChatOwnBubble else WorkspaceSurface
    val authorColor = chatAuthorColor(message)
    val actionLabel = stringResource(R.string.chat_message_actions)
    val shape = RoundedCornerShape(
        topStart = 8.dp, topEnd = 8.dp,
        bottomStart = if (!message.own && endsGroup) 0.dp else 8.dp,
        bottomEnd = if (message.own && endsGroup) 0.dp else 8.dp,
    )
    Box(
        Modifier.fillMaxWidth(),
        contentAlignment = if (message.own) Alignment.CenterEnd else Alignment.CenterStart,
    ) {
        Column(horizontalAlignment = if (message.own) Alignment.End else Alignment.Start) {
            Box {
                Row(Modifier.padding(end = if (message.own) 8.dp else 0.dp), verticalAlignment = Alignment.Bottom) {
                    if (!message.own && (message.sender != null || message.avatar != null)) {
                        Box(Modifier.padding(end = 4.dp).size(30.dp), contentAlignment = Alignment.Center) {
                            if (endsGroup) ChatMessageAvatar(message, authorColor)
                        }
                    }
                    if (!message.own) ChatBubbleTail(fill, own = false, visible = endsGroup)
                    Box {
                        Column(
                            Modifier.widthIn(max = 312.dp).testTag("chatMessage-${message.id}")
                                .clip(shape).background(fill)
                                .then(if (showActions) Modifier.combinedClickable(
                                    onClick = { menu = true },
                                    onClickLabel = actionLabel,
                                    onLongClick = { menu = true },
                                    onLongClickLabel = actionLabel,
                                ) else Modifier)
                                .heightIn(min = 44.dp).padding(horizontal = 12.dp, vertical = 12.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            if (!followsAuthor) message.sender?.let {
                                Text(it, color = authorColor, style = WorkspaceLabel, maxLines = 2,
                                    overflow = TextOverflow.Ellipsis)
                            }
                            for (quote in message.quotes) ChatQuotedMessage(message.id, quote, message.own)
                            for (forward in message.forwards) ChatForwardedMessage(message.id, forward)
                            val canUseAttachment = message.delivery == null || message.delivery == ChatMessageDelivery.Confirmed
                            for (file in message.attachments) {
                                ChatMessageAttachment(
                                    file,
                                    onSaveAttachment?.takeIf { canUseAttachment }?.let { save -> { save(message.id, file) } },
                                    onPreviewAttachment?.takeIf { canUseAttachment && canPreviewWorkspaceAttachment(file) }
                                        ?.let { preview -> { preview(message.id, file) } },
                                )
                            }
                            val metadata: @Composable () -> Unit = { ChatBubbleMetadata(message) }
                            val hasMetadata = message.timeLabel != null || message.starred || message.delivery != null
                            val inlineMetadata = hasMetadata &&
                                (message.delivery == null || message.delivery == ChatMessageDelivery.Confirmed)
                            when {
                                message.stickerId != null && loadSticker != null -> {
                                    ChatStickerArt(message.stickerId, stringResource(R.string.chat_sticker), loadSticker,
                                        Modifier.size(112.dp))
                                    if (hasMetadata) Box(Modifier.align(Alignment.End)) { metadata() }
                                }
                                message.poll != null -> {
                                    ChatPollCard(message.id, message.poll, onPollVote, onPollVoters)
                                    if (hasMetadata) Box(Modifier.align(Alignment.End)) { metadata() }
                                }
                                message.body.isNotEmpty() -> {
                                    val styled = remember(message.body, message.renderFormatting) {
                                        if (message.renderFormatting) styledChatMessage(message.body) else AnnotatedString(message.body)
                                    }
                                    if (inlineMetadata) MessageTextWithMetadata(
                                        styled, metadata,
                                        if (message.quotes.isEmpty()) Modifier else Modifier.fillMaxWidth(),
                                    )
                                    else {
                                        Text(styled, color = WorkspaceText, style = WorkspaceBody)
                                        if (hasMetadata) Box(Modifier.align(Alignment.End)) { metadata() }
                                    }
                                }
                                hasMetadata -> Box(Modifier.align(Alignment.End)) { metadata() }
                            }
                            if (message.delivery == ChatMessageDelivery.Failed && onRetryMessage != null) {
                                TextButton(onClick = { onRetryMessage(message.id) }, modifier = Modifier.align(Alignment.End)) {
                                    Text(stringResource(R.string.chat_catalog_retry))
                                }
                            }
                        }
                        ChatMessageMenu(
                            expanded = menu && showActions, own = message.own, actions = actions,
                            quickReactions = quickReactions.takeIf { canReact }.orEmpty(),
                            onDismiss = { menu = false },
                            onQuickReaction = { onReaction?.invoke(message.id, it) },
                            onAction = { action ->
                                if (action == ChatMessageAction.Delete) confirmDelete = true
                                else onMessageAction?.invoke(message.id, action)
                            },
                        )
                    }
                }
                if (message.own) ChatBubbleTail(fill, own = true, visible = endsGroup, modifier = Modifier.align(Alignment.BottomEnd))
            }
            if (message.reactions.isNotEmpty()) {
                val start = if (message.own) 0.dp else if (message.sender != null || message.avatar != null) 42.dp else 8.dp
                MessageReactionRow(message, Modifier.padding(start = start, top = 4.dp, end = if (message.own) 8.dp else 0.dp),
                    onReaction?.takeIf { canReact })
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

/** Использует стабильный цвет известного автора и акцент для собственной строки. */
@Composable
private fun chatAuthorColor(message: ChatHistoryRow.Message): Color {
    if (message.own) return WorkspaceAccent
    val id = message.authorId ?: message.sender.orEmpty()
    return ChatAuthorColors[(id.hashCode() and Int.MAX_VALUE) % ChatAuthorColors.size]
}

/** Показывает подтверждённое изображение или инициалы отображаемого имени. */
@Composable
private fun ChatMessageAvatar(message: ChatHistoryRow.Message, authorColor: Color) {
    Box(Modifier.size(30.dp).clip(CircleShape).background(authorColor.copy(alpha = 0.20f)),
        contentAlignment = Alignment.Center) {
        if (message.avatar != null) {
            Image(message.avatar, contentDescription = null, modifier = Modifier.size(30.dp),
                contentScale = ContentScale.Crop)
        } else {
            val initials = remember(message.sender) {
                val characters = BreakIterator.getCharacterInstance()
                message.sender.orEmpty().trim().split(Regex("\\s+")).filter(String::isNotEmpty).take(2)
                    .joinToString("") { word ->
                        characters.setText(word)
                        word.substring(0, characters.next()).uppercase()
                    }
            }
            Text(initials, color = authorColor, style = WorkspaceLabel.copy(fontSize = 12.sp),
                modifier = Modifier.clearAndSetSemantics {})
        }
    }
}

/** Добавляет хвост снизу у края последнего пузыря в группе. */
@Composable
private fun ChatBubbleTail(fill: Color, own: Boolean, visible: Boolean, modifier: Modifier = Modifier) {
    Box(modifier.width(8.dp).height(12.dp).drawBehind {
        if (!visible) return@drawBehind
        val onRight = own == (layoutDirection == LayoutDirection.Ltr)
        val inner = if (onRight) 0f else size.width
        val outer = if (onRight) size.width else 0f
        val path = Path().apply {
            moveTo(inner, 0f)
            cubicTo(inner, size.height * 0.45f, (inner + outer) / 2, size.height * 0.78f, outer, size.height)
            lineTo(inner, size.height)
            close()
        }
        drawPath(path, fill)
    })
}

/** Размещает метаданные у последней строки, если они помещаются без перекрытия. */
@Composable
private fun MessageTextWithMetadata(body: AnnotatedString, metadata: @Composable () -> Unit, modifier: Modifier) {
    val measurer = rememberTextMeasurer()
    SubcomposeLayout(modifier) { constraints ->
        val loose = constraints.copy(minWidth = 0, minHeight = 0)
        val laidOutText = measurer.measure(body, style = WorkspaceBody, constraints = loose)
        val text = subcompose("text") { Text(body, color = WorkspaceText, style = WorkspaceBody) }
            .single().measure(loose)
        val trailing = subcompose("metadata", metadata).single().measure(loose)
        val gap = 8.dp.roundToPx()
        val lastLine = laidOutText.lineCount - 1
        val lastWidth = ceil(laidOutText.getLineRight(lastLine) - laidOutText.getLineLeft(lastLine)).toInt()
        val trailingBaseline = trailing[FirstBaseline].takeUnless { it == AlignmentLine.Unspecified }
        val textBaseline = text[LastBaseline].takeUnless { it == AlignmentLine.Unspecified }
        val isLeftToRight = laidOutText.getParagraphDirection(laidOutText.getLineStart(lastLine)) == ResolvedTextDirection.Ltr
        val matchesLayout = isLeftToRight == (layoutDirection == LayoutDirection.Ltr)
        val fits = matchesLayout && lastWidth + gap + trailing.width <= loose.maxWidth &&
            trailingBaseline != null && textBaseline != null
        val width = maxOf(text.width, if (fits) lastWidth + gap + trailing.width else trailing.width)
            .coerceIn(constraints.minWidth, constraints.maxWidth)
        val trailingTop = if (fits) maxOf(0, requireNotNull(textBaseline) - requireNotNull(trailingBaseline))
        else text.height + 2.dp.roundToPx()
        val height = maxOf(text.height, trailingTop + trailing.height).coerceIn(constraints.minHeight, constraints.maxHeight)
        layout(width, height) {
            text.placeRelative(0, 0)
            trailing.placeRelative(width - trailing.width, trailingTop)
        }
    }
}

/** Сохраняет понятные статусы очереди и не выдаёт отправку за прочтение. */
@Composable
private fun ChatBubbleMetadata(message: ChatHistoryRow.Message) {
    Row(horizontalArrangement = Arrangement.spacedBy(5.dp), verticalAlignment = Alignment.CenterVertically) {
        if (message.starred) {
            val starred = stringResource(R.string.chat_message_starred)
            Box(Modifier.semantics { contentDescription = starred }) {
                ChatConversationIcon(R.drawable.chat_conversation_star, WorkspaceAccent, 16)
            }
        }
        message.timeLabel?.let { Text(it, color = WorkspaceSecondary, style = ChatMessageTime) }
        val delivery = when (message.delivery) {
            ChatMessageDelivery.Sending -> R.string.chat_message_sending
            ChatMessageDelivery.Failed -> R.string.chat_message_not_sent
            ChatMessageDelivery.Uncertain -> R.string.chat_message_uncertain
            ChatMessageDelivery.Confirmed, null -> null
        }
        delivery?.let {
            Text(stringResource(it), color = if (message.delivery == ChatMessageDelivery.Failed) WorkspaceError else WorkspaceSecondary,
                style = ChatMessageTime)
        }
        if (message.delivery == ChatMessageDelivery.Confirmed) {
            val sent = stringResource(R.string.chat_message_sent)
            Box(Modifier.testTag("chatDeliveryConfirmed-${message.id}").semantics { contentDescription = sent }) {
                ChatConversationIcon(R.drawable.chat_conversation_confirmed, size = 18)
            }
        }
    }
}

/** Сохраняет цитирование по данным Core, включая отсутствующую выдержку. */
@Composable
private fun ChatQuotedMessage(id: String, quote: ChatQuoteUi, own: Boolean) {
    val accent = WorkspaceAccent
    Column(
        Modifier.fillMaxWidth().testTag("chatQuote-$id").clip(RoundedCornerShape(8.dp))
            .background(accent.copy(alpha = if (own) 0.23f else 0.14f))
            .drawBehind {
                val stroke = 2.dp.toPx()
                val x = if (layoutDirection == LayoutDirection.Ltr) 0f else size.width - stroke
                drawRect(accent, topLeft = androidx.compose.ui.geometry.Offset(x, 0f),
                    size = androidx.compose.ui.geometry.Size(stroke, size.height))
            }
            .padding(start = 10.dp, end = 8.dp, top = 6.dp, bottom = 6.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        val caption = quote.author ?: stringResource(
            if (quote.excerpt == null) R.string.chat_quote_unavailable else R.string.chat_message_reply,
        )
        Text(caption, color = accent, style = WorkspaceLabel, maxLines = 2, overflow = TextOverflow.Ellipsis)
        quote.excerpt?.let { Text(it, color = WorkspaceText, style = WorkspaceBody, maxLines = 2,
            overflow = TextOverflow.Ellipsis) }
    }
}

/** Оформляет на отдельной поверхности подтверждённый блок пересылки. */
@Composable
private fun ChatForwardedMessage(id: String, forward: ChatForwardUi) {
    Column(
        Modifier.testTag("chatForward-$id").background(WorkspaceBackground, RoundedCornerShape(8.dp))
            .padding(horizontal = 8.dp, vertical = 6.dp),
    ) {
        Text(stringResource(R.string.chat_forward_card), color = WorkspaceAccent, style = WorkspaceLabel)
        forward.author?.let { Text(it, color = WorkspaceText, style = WorkspaceLabel) }
        forward.source?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceBody) }
        Text(forward.body ?: stringResource(R.string.chat_forward_unavailable), color = WorkspaceText, style = WorkspaceBody)
    }
}

/** Размещает реакции на собственных поверхностях под пузырём. */
@Composable
private fun MessageReactionRow(
    message: ChatHistoryRow.Message,
    modifier: Modifier,
    onReaction: ((String, String) -> Unit)?,
) {
    Row(modifier.widthIn(max = 312.dp).horizontalScroll(rememberScrollState()).testTag("chatReactions-${message.id}"),
        horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        for (reaction in message.reactions) {
            val fill = when {
                reaction.own -> WorkspaceAccent
                message.own -> Color(0xFF704825)
                else -> WorkspaceSelected
            }
            val press = onReaction?.let { react ->
                Modifier.heightIn(min = 48.dp).widthIn(min = 48.dp)
                    .toggleable(value = reaction.own, role = Role.Checkbox,
                        onValueChange = { react(message.id, reaction.emoji) })
            } ?: Modifier
            Box(press.testTag("chatReaction-${message.id}-${reaction.emoji}"), contentAlignment = Alignment.TopCenter) {
                Text(
                    "${reaction.glyph} ${reaction.count}",
                    modifier = Modifier.background(fill, CircleShape)
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                    color = if (reaction.own) WorkspaceBackground else WorkspaceText,
                    style = WorkspaceBody,
                )
            }
        }
    }
}

/** Привязывает меню к пузырю и показывает только разрешённые действия. */
@Composable
private fun ChatMessageMenu(
    expanded: Boolean,
    own: Boolean,
    actions: Set<ChatMessageAction>,
    quickReactions: List<ChatReactionOption>,
    onDismiss: () -> Unit,
    onQuickReaction: (String) -> Unit,
    onAction: (ChatMessageAction) -> Unit,
) {
    DropdownMenu(
        expanded = expanded, onDismissRequest = onDismiss,
        shape = RoundedCornerShape(8.dp), containerColor = WorkspaceSurface,
        modifier = Modifier.widthIn(min = 200.dp, max = 252.dp).testTag("chatMessageMenu"),
    ) {
        if (quickReactions.isNotEmpty()) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), horizontalArrangement = Arrangement.SpaceEvenly) {
                for (reaction in quickReactions.take(4)) {
                    TextButton(onClick = { onDismiss(); onQuickReaction(reaction.emoji) },
                        modifier = Modifier.testTag("chatQuickReaction-${reaction.emoji}").widthIn(min = 48.dp)) {
                        Text(reaction.glyph, style = WorkspaceBody.copy(fontSize = 18.sp))
                    }
                }
            }
        }
        for (action in ChatMessageAction.entries.filter { it in actions }) {
            val icon = when (action) {
                ChatMessageAction.Reply -> R.drawable.chat_conversation_reply
                ChatMessageAction.React -> R.drawable.chat_conversation_emoji
                ChatMessageAction.Forward -> R.drawable.chat_conversation_forward
                ChatMessageAction.Star, ChatMessageAction.Unstar -> R.drawable.chat_conversation_star
                ChatMessageAction.Edit -> R.drawable.chat_conversation_edit
                ChatMessageAction.Delete -> R.drawable.chat_conversation_delete
            }
            DropdownMenuItem(
                text = { Text(stringResource(action.label), style = WorkspaceBody, color = WorkspaceText) },
                leadingIcon = { ChatConversationIcon(icon, if (action == ChatMessageAction.Delete && own) WorkspaceError
                    else WorkspaceSecondary, 20) },
                modifier = Modifier.testTag("chatAction-${action.name}"),
                onClick = { onDismiss(); onAction(action) },
            )
        }
    }
}
