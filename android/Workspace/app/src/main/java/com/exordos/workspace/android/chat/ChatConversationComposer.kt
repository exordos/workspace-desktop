package com.exordos.workspace.android.chat

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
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

private val ChatComposerText = WorkspaceBody.copy(fontSize = 16.sp)
private val ChatComposerFieldShape = RoundedCornerShape(12.dp)

/** Собирает контекст, вложения и поле ввода на одной поверхности. */
@Composable
internal fun ConversationComposer(
    draft: String,
    canSend: Boolean,
    onDraftChanged: (String) -> Unit,
    onSend: () -> Unit,
    onAttach: (() -> Unit)?,
    files: List<ChatAttachmentPreview>,
    onRemoveAttachment: ((String) -> Unit)?,
    context: ChatComposeContext?,
    onCancelContext: (() -> Unit)?,
    formattingAvailable: Boolean,
    onAddSticker: (() -> Unit)?,
    onAddPoll: (() -> Unit)?,
) {
    val label = stringResource(R.string.chat_message_placeholder)
    var field by remember { mutableStateOf(TextFieldValue(draft, TextRange(draft.length))) }
    var formatError by remember { mutableStateOf(false) }
    val current = if (field.text == draft) field else TextFieldValue(draft, TextRange(draft.length))
    SideEffect { if (field.text != draft) field = current }
    val hasContent = draft.isNotBlank() || files.isNotEmpty()

    Column(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(topStart = 12.dp, topEnd = 12.dp))
            .background(WorkspaceSurface)
            .padding(horizontal = 12.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (context != null) ComposerContextCard(context, onCancelContext)
        if (files.isNotEmpty()) ChatAttachmentTray(files, onRemoveAttachment)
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
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = WorkspaceError,
            )
        }
        Row(
            Modifier.fillMaxWidth().heightIn(min = 48.dp)
                .clip(ChatComposerFieldShape).background(WorkspaceBackground),
            verticalAlignment = Alignment.Bottom,
        ) {
            if (onAttach != null) {
                ChatComposerIcon(
                    R.drawable.chat_conversation_attach, stringResource(R.string.chat_attachment_add),
                    "chatAttach", onAttach,
                )
            }
            BasicTextField(
                value = current,
                onValueChange = { edited ->
                    field = edited
                    if (edited.text != draft) onDraftChanged(edited.text)
                    formatError = false
                },
                modifier = Modifier.weight(1f).testTag("chatComposer").semantics { contentDescription = label },
                textStyle = ChatComposerText.copy(color = WorkspaceText),
                cursorBrush = SolidColor(WorkspaceAccent),
                maxLines = 5,
                decorationBox = { input ->
                    Box(
                        Modifier.fillMaxWidth().heightIn(min = 48.dp)
                            .padding(start = if (onAttach == null) 12.dp else 0.dp, end = 8.dp)
                            .padding(vertical = 8.dp),
                        contentAlignment = Alignment.CenterStart,
                    ) {
                        if (draft.isEmpty()) {
                            Text(label, Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary,
                                style = ChatComposerText, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        }
                        input()
                    }
                },
            )
            if (onAddSticker != null || onAddPoll != null) {
                ChatComposerActions(onAddSticker, onAddPoll)
            }
            if (hasContent) {
                ChatComposerIcon(
                    R.drawable.chat_conversation_send, stringResource(R.string.chat_message_send),
                    "chatSend", onSend, enabled = canSend, filled = true,
                )
            }
        }
    }
}

/** Показывает действие и выдержку с отдельной кнопкой закрытия. */
@Composable
private fun ComposerContextCard(context: ChatComposeContext, onClose: (() -> Unit)?) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 53.dp).clip(RoundedCornerShape(8.dp))
            .background(WorkspaceSelected.copy(alpha = 0.45f))
            .padding(start = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.width(2.dp).size(height = 36.dp, width = 2.dp)
            .clip(RoundedCornerShape(2.dp)).background(WorkspaceAccent))
        Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
            val label = when {
                context.action == ChatMessageAction.Edit -> stringResource(R.string.chat_conversation_editing)
                context.action == ChatMessageAction.Reply && context.author != null ->
                    stringResource(R.string.chat_conversation_reply_to, context.author)
                else -> stringResource(context.action.label)
            }
            Text(label, color = WorkspaceAccent, style = WorkspaceLabel, maxLines = 2, overflow = TextOverflow.Ellipsis)
            Text(context.preview, color = WorkspaceText, style = WorkspaceBody, maxLines = 2,
                overflow = TextOverflow.Ellipsis)
        }
        if (onClose != null) {
            ChatComposerIcon(
                R.drawable.chat_conversation_close, stringResource(R.string.chat_message_cancel),
                "chatCancelComposerAction", onClose, iconSize = 22,
            )
        }
    }
}

/** Даёт видимой пиктограмме самостоятельную область нажатия 48 dp. */
@Composable
private fun ChatComposerIcon(
    @DrawableRes asset: Int,
    description: String,
    tag: String,
    onClick: () -> Unit,
    enabled: Boolean = true,
    filled: Boolean = false,
    iconSize: Int = 24,
) {
    IconButton(
        onClick = onClick,
        enabled = enabled,
        modifier = Modifier.size(48.dp).testTag(tag).semantics { contentDescription = description },
    ) {
        if (filled) {
            val fill = if (enabled) WorkspaceAccent else WorkspaceSelected
            Box(Modifier.size(40.dp).background(fill, ChatComposerFieldShape), contentAlignment = Alignment.Center) {
                ChatConversationIcon(asset, if (enabled) WorkspaceBackground else WorkspaceSecondary, iconSize)
            }
        } else {
            ChatConversationIcon(asset, WorkspaceSecondary, iconSize)
        }
    }
}

/** Показывает только те дополнительные действия, которые доступны в текущем чате. */
@Composable
private fun ChatComposerActions(onAddSticker: (() -> Unit)?, onAddPoll: (() -> Unit)?) {
    val sticker = stringResource(R.string.chat_stickers)
    val poll = stringResource(R.string.chat_poll_create)
    if (onAddSticker == null || onAddPoll == null) {
        ChatComposerIcon(
            if (onAddSticker != null) R.drawable.chat_conversation_emoji else R.drawable.chat_conversation_poll,
            if (onAddSticker != null) sticker else poll,
            "chatComposerActions", requireNotNull(onAddSticker ?: onAddPoll),
        )
        return
    }
    var expanded by remember { mutableStateOf(false) }
    Box {
        ChatComposerIcon(R.drawable.chat_conversation_emoji, stringResource(R.string.chat_composer_actions),
            "chatComposerActions", { expanded = true })
        DropdownMenu(
            expanded = expanded, onDismissRequest = { expanded = false },
            shape = RoundedCornerShape(8.dp), containerColor = WorkspaceSurface,
        ) {
            DropdownMenuItem(
                text = { Text(sticker, style = WorkspaceBody) },
                leadingIcon = { ChatConversationIcon(R.drawable.chat_conversation_emoji) },
                modifier = Modifier.testTag("chatOpenStickers"),
                onClick = { expanded = false; onAddSticker() },
            )
            DropdownMenuItem(
                text = { Text(poll, style = WorkspaceBody) },
                leadingIcon = { ChatConversationIcon(R.drawable.chat_conversation_poll) },
                modifier = Modifier.testTag("chatCreatePoll"),
                onClick = { expanded = false; onAddPoll() },
            )
        }
    }
}

/** Рисует векторный знак. Доступную подпись задаёт его родительское действие. */
@Composable
internal fun ChatConversationIcon(@DrawableRes asset: Int, tint: Color = WorkspaceSecondary, size: Int = 24) {
    Icon(painterResource(asset), contentDescription = null, modifier = Modifier.size(size.dp), tint = tint)
}
