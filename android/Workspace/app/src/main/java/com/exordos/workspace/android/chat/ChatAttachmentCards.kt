package com.exordos.workspace.android.chat

import android.text.format.Formatter
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import uniffi.workspace_android.WorkspaceAttachmentInfo

data class ChatAttachmentPreview(
    val key: String, val name: String?, val uploading: Boolean, val error: Int? = null, val sizeBytes: Long? = null,
)

@Composable
internal fun ChatAttachmentTray(files: List<ChatAttachmentPreview>, onRemove: ((String) -> Unit)?) {
    val context = LocalContext.current
    LazyRow(Modifier.padding(horizontal = 10.dp, vertical = 6.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        items(files, key = { it.key }) { file ->
            Column(Modifier.width(116.dp).background(WorkspaceSurface, RoundedCornerShape(8.dp))
                .padding(start = 8.dp, end = 4.dp, bottom = 8.dp).testTag("chatPreparedFile-${file.key}")) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.weight(1f).size(28.dp), contentAlignment = Alignment.CenterStart) {
                        if (file.uploading) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                        else Text("▤", color = WorkspaceSecondary)
                    }
                    if (onRemove != null) {
                        val label = stringResource(R.string.chat_attachment_remove)
                        IconButton({ onRemove(file.key) }, Modifier.testTag("chatRemoveFile-${file.key}")
                            .semantics { contentDescription = label }) { Text("×", color = WorkspaceText) }
                    }
                }
                Text(file.name ?: stringResource(R.string.chat_attachment_preparing), color = WorkspaceText,
                    style = WorkspaceCaption, maxLines = 2, overflow = TextOverflow.Ellipsis)
                file.sizeBytes?.let { Text(Formatter.formatShortFileSize(context, it), color = WorkspaceSecondary, style = WorkspaceCaption) }
                file.error?.let { Text(stringResource(it), color = WorkspaceError, style = WorkspaceCaption) }
            }
        }
    }
}

@Composable
internal fun ChatMessageAttachment(
    file: WorkspaceAttachmentInfo,
    onSave: (() -> Unit)?,
    onPreview: (() -> Unit)? = null,
) {
    val context = LocalContext.current
    val size = file.sizeBytes?.takeIf { it <= Long.MAX_VALUE.toULong() }
        ?.let { Formatter.formatShortFileSize(context, it.toLong()) }
    val type = file.name.substringAfterLast('.', "").takeIf { it.length in 1..8 }
        ?.uppercase(java.util.Locale.ROOT) ?: file.contentType
    Row(Modifier.padding(vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(40.dp).background(WorkspaceBackground, RoundedCornerShape(8.dp)), contentAlignment = Alignment.Center) {
            Text("▤", color = WorkspaceSecondary)
        }
        Column(Modifier.weight(1f)) {
            Text(file.name, color = WorkspaceText, style = WorkspaceBody, maxLines = 2, overflow = TextOverflow.Ellipsis)
            val label = listOfNotNull(type, size).joinToString(" · ")
            if (label.isNotEmpty()) Text(label, color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 1,
                overflow = TextOverflow.Ellipsis)
        }
        if (onSave != null || onPreview != null) {
            Column {
                if (onPreview != null) TextButton(onClick = onPreview, modifier = Modifier.testTag("chatPreviewFile-${file.id}")) {
                    Text(stringResource(R.string.workspace_preview_open))
                }
                if (onSave != null) TextButton(onClick = onSave, modifier = Modifier.testTag("chatSaveFile-${file.id}")) {
                    Text(stringResource(R.string.chat_attachment_save))
                }
            }
        }
    }
}
