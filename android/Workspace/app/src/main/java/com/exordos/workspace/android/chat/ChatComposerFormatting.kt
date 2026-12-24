package com.exordos.workspace.android.chat

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextDecoration
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import uniffi.workspace_android.ChatTextStyle
import uniffi.workspace_android.formatChatSelection
import uniffi.workspace_android.renderChatFormatting

/** Сохраняет полученное от Core выделение в единицах UTF-16 Android. */
internal fun formatChatInput(value: TextFieldValue, style: ChatTextStyle): TextFieldValue {
    val result = formatChatSelection(value.text, value.selection.start.toUInt(), value.selection.end.toUInt(), style)
    return TextFieldValue(result.text, TextRange(result.selectionStart.toInt(), result.selectionEnd.toInt()))
}

/** Рисует подтверждённые диапазоны над уже очищенной подписью Core. */
internal fun styledChatMessage(displayBody: String): AnnotatedString {
    val projection = renderChatFormatting(displayBody)
    return buildAnnotatedString {
        append(projection.text)
        for (span in projection.spans) {
            val start = span.start.toInt()
            val end = span.end.toInt()
            if (start !in 0 until end || end > length) continue
            val style = when (span.style) {
                ChatTextStyle.BOLD -> SpanStyle(fontWeight = FontWeight.Bold)
                ChatTextStyle.ITALIC -> SpanStyle(fontStyle = FontStyle.Italic)
                ChatTextStyle.STRIKETHROUGH -> SpanStyle(textDecoration = TextDecoration.LineThrough)
                ChatTextStyle.CODE -> SpanStyle(fontFamily = FontFamily.Monospace)
            }
            addStyle(style, start, end)
        }
    }
}

/** Показывает доступные стили для текущего выделения. */
@Composable
internal fun ChatFormattingBar(apply: (ChatTextStyle) -> Unit) {
    Row(Modifier.fillMaxWidth().background(WorkspaceSurface).horizontalScroll(rememberScrollState())) {
        for (style in ChatTextStyle.entries) {
            val label = when (style) {
                ChatTextStyle.BOLD -> R.string.chat_format_bold
                ChatTextStyle.ITALIC -> R.string.chat_format_italic
                ChatTextStyle.STRIKETHROUGH -> R.string.chat_format_strike
                ChatTextStyle.CODE -> R.string.chat_format_code
            }
            val description = stringResource(label)
            IconButton(
                onClick = { apply(style) },
                modifier = Modifier.testTag("chatFormat-${style.name}").semantics { contentDescription = description },
            ) {
                Text(
                    when (style) {
                        ChatTextStyle.BOLD -> "B"
                        ChatTextStyle.ITALIC -> "I"
                        ChatTextStyle.STRIKETHROUGH -> "S"
                        ChatTextStyle.CODE -> "‹/›"
                    },
                    Modifier.clearAndSetSemantics {},
                    color = WorkspaceText,
                    fontWeight = if (style == ChatTextStyle.BOLD) FontWeight.Bold else FontWeight.Normal,
                    fontStyle = if (style == ChatTextStyle.ITALIC) FontStyle.Italic else FontStyle.Normal,
                    textDecoration = if (style == ChatTextStyle.STRIKETHROUGH) TextDecoration.LineThrough else null,
                )
            }
        }
    }
}
