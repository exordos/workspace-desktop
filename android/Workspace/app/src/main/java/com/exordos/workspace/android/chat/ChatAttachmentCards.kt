package com.exordos.workspace.android.chat

import android.text.format.Formatter
import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceDivider
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSelected
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import java.util.Locale
import uniffi.workspace_android.WorkspaceAttachmentInfo

data class ChatAttachmentPreview(
    val key: String, val name: String?, val uploading: Boolean, val error: Int? = null, val sizeBytes: Long? = null,
)

private val ChatFileShape = RoundedCornerShape(8.dp)

/** Показывает очередь вложений и позволяет снять каждое вложение отдельно. */
@Composable
internal fun ChatAttachmentTray(files: List<ChatAttachmentPreview>, onRemove: ((String) -> Unit)?) {
    val context = LocalContext.current
    LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        items(files, key = { it.key }) { file ->
            val summary = chatAttachmentSummary(file.name, null, file.sizeBytes?.let {
                Formatter.formatShortFileSize(context, it)
            })
            Box(Modifier.width(108.dp).testTag("chatPreparedFile-${file.key}")) {
                Column(
                    Modifier.padding(top = 8.dp, end = 8.dp).width(100.dp).heightIn(min = 100.dp)
                        .clip(ChatFileShape).background(WorkspaceSurface).border(1.dp, WorkspaceDivider, ChatFileShape),
                    horizontalAlignment = Alignment.Start,
                    verticalArrangement = Arrangement.Bottom,
                ) {
                    Box(
                        Modifier.size(width = 100.dp, height = 50.dp).background(WorkspaceBackground),
                        contentAlignment = Alignment.Center,
                    ) {
                        ChatConversationIcon(chatAttachmentIcon(file.name, null))
                        if (file.uploading) {
                            Box(Modifier.fillMaxSize().background(WorkspaceBackground.copy(alpha = 0.65f)),
                                contentAlignment = Alignment.Center) {
                                CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp, color = WorkspaceAccent)
                            }
                        }
                    }
                    Column(Modifier.padding(horizontal = 8.dp, vertical = 6.dp)) {
                        Text(file.name ?: stringResource(R.string.chat_attachment_preparing), color = WorkspaceText,
                            style = WorkspaceCaption, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        if (summary.isNotEmpty()) {
                            Text(summary, color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 1,
                                overflow = TextOverflow.Ellipsis)
                        }
                        file.error?.let {
                            Text(stringResource(it), Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                                color = WorkspaceError, style = WorkspaceCaption)
                        }
                    }
                }
                if (onRemove != null) {
                    val label = stringResource(R.string.chat_attachment_remove)
                    IconButton(
                        onClick = { onRemove(file.key) },
                        modifier = Modifier.align(Alignment.TopEnd).size(48.dp)
                            .testTag("chatRemoveFile-${file.key}").semantics { contentDescription = label },
                    ) {
                        Box(Modifier.size(22.dp).background(WorkspaceSelected, CircleShape)
                            .border(1.dp, WorkspaceDivider, CircleShape), contentAlignment = Alignment.Center) {
                            ChatConversationIcon(R.drawable.chat_conversation_close, WorkspaceText, 16)
                        }
                    }
                }
            }
        }
    }
}

/** Показывает тип, имя и размер файла. Доступные операции остаются отдельными кнопками. */
@Composable
internal fun ChatMessageAttachment(
    file: WorkspaceAttachmentInfo,
    onSave: (() -> Unit)?,
    onPreview: (() -> Unit)? = null,
) {
    val context = LocalContext.current
    val size = file.sizeBytes?.takeIf { it <= Long.MAX_VALUE.toULong() }
        ?.let { Formatter.formatShortFileSize(context, it.toLong()) }
    val summary = chatAttachmentSummary(file.name, file.contentType, size)
    Column {
        Row(Modifier.padding(vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(40.dp).background(WorkspaceBackground, ChatFileShape), contentAlignment = Alignment.Center) {
                ChatConversationIcon(chatAttachmentIcon(file.name, file.contentType))
            }
            Column(Modifier.weight(1f, fill = false)) {
                Text(file.name, color = WorkspaceText, style = WorkspaceLabel.copy(fontSize = WorkspaceCaption.fontSize),
                    maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (summary.isNotEmpty()) {
                    Text(summary, color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 1,
                        overflow = TextOverflow.Ellipsis)
                }
            }
        }
        if (onSave != null || onPreview != null) {
            androidx.compose.foundation.layout.FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                if (onPreview != null) TextButton(onClick = onPreview, modifier = Modifier.testTag("chatPreviewFile-${file.id}")) {
                    Text(stringResource(R.string.workspace_preview_open), style = WorkspaceBody)
                }
                if (onSave != null) TextButton(onClick = onSave, modifier = Modifier.testTag("chatSaveFile-${file.id}")) {
                    Text(stringResource(R.string.chat_attachment_save), style = WorkspaceBody)
                }
            }
        }
    }
}

/** Возвращает расширение файла для подписи и выбора векторного знака. */
private fun attachmentExtension(name: String?): String? =
    name?.substringAfterLast('.', "")?.takeIf { it.length in 1..8 }?.lowercase(Locale.ROOT)

/** Объединяет тип и размер, если они подтверждены. */
private fun chatAttachmentSummary(name: String?, contentType: String?, size: String?): String =
    listOfNotNull(attachmentExtension(name)?.uppercase(Locale.ROOT) ?: contentType, size).joinToString(" · ")

/** Выбирает знак по известному типу без чтения содержимого файла. */
@DrawableRes
private fun chatAttachmentIcon(name: String?, contentType: String?): Int {
    val extension = attachmentExtension(name)
    return when {
        contentType?.startsWith("image/") == true || extension in setOf("png", "jpg", "jpeg", "webp", "gif") ->
            R.drawable.chat_conversation_image
        extension in setOf("csv", "tsv", "xls", "xlsx", "ods") -> R.drawable.chat_conversation_table
        extension in setOf("kt", "java", "rs", "js", "ts", "tsx", "html", "css", "xml", "json") -> R.drawable.chat_conversation_code
        else -> R.drawable.chat_conversation_file
    }
}
