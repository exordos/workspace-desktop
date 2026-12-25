package com.exordos.workspace.android.mail

import android.text.format.Formatter
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceInput
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceText
import java.util.Locale
import uniffi.workspace_android.WorkspaceAttachmentInfo

/** Открывает доступный системный выбор через отдельную кнопку панели. */
@Composable
internal fun MailComposeAttachmentAction(
    @DrawableRes icon: Int,
    @StringRes label: Int,
    tag: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    IconButton(onClick, Modifier.size(48.dp).testTag(tag), enabled = enabled) {
        Icon(
            painterResource(icon),
            contentDescription = stringResource(label),
            modifier = Modifier.size(24.dp),
            tint = if (enabled) WorkspaceAccent else WorkspaceSecondary,
        )
    }
}

/** Показывает компактный файл черновика. Касание файла открывает его доступные операции. */
@Composable
internal fun WorkspaceMailDraftAttachmentCard(
    info: WorkspaceAttachmentInfo,
    enabled: Boolean,
    onSave: () -> Unit,
    onRemove: (() -> Unit)?,
    onPreview: (() -> Unit)? = null,
) {
    var expanded by remember(info.id) { mutableStateOf(false) }
    val context = LocalContext.current
    val size = info.sizeBytes?.takeIf { it <= Long.MAX_VALUE.toULong() }
        ?.let { Formatter.formatShortFileSize(context, it.toLong()) }
    val extension = info.name.substringAfterLast('.', "").takeIf { it.length in 1..8 }
    val caption = listOfNotNull(extension?.uppercase(Locale.ROOT) ?: info.contentType, size).joinToString(" · ")
    val shape = RoundedCornerShape(8.dp)
    Row(
        Modifier.width(240.dp).heightIn(min = 56.dp).clip(shape).background(WorkspaceInput).padding(start = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.weight(1f)) {
            Row(
                Modifier.heightIn(min = 48.dp).testTag("mailDraftAttachment-" + info.id)
                    .clickable(
                        enabled = enabled, role = Role.Button,
                        onClickLabel = stringResource(R.string.mail_compose_attachment_actions, info.name),
                    ) { expanded = true }.padding(horizontal = 4.dp, vertical = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier.size(40.dp).background(WorkspaceBackground, shape),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(painterResource(R.drawable.mail_compose_file), null,
                        Modifier.size(20.dp), tint = WorkspaceSecondary)
                }
                Column(Modifier.weight(1f)) {
                    Text(info.name, color = WorkspaceText, style = WorkspaceLabel.copy(fontSize = WorkspaceCaption.fontSize),
                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (caption.isNotEmpty()) {
                        Text(caption, color = WorkspaceSecondary, style = WorkspaceCaption,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
            DropdownMenu(expanded = expanded && enabled, onDismissRequest = { expanded = false }) {
                if (onPreview != null) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.workspace_preview_open)) },
                        onClick = { expanded = false; onPreview() },
                    )
                }
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.mail_attachment_save)) },
                    onClick = { expanded = false; onSave() },
                    modifier = Modifier.testTag("mailSaveAttachment-" + info.id),
                )
            }
        }
        if (onRemove != null) {
            IconButton(onRemove, Modifier.size(48.dp).testTag("mailRemoveAttachment-" + info.id), enabled = enabled) {
                Icon(
                    painterResource(R.drawable.mail_compose_close),
                    contentDescription = stringResource(R.string.mail_compose_remove_attachment, info.name),
                    modifier = Modifier.size(20.dp),
                    tint = WorkspaceSecondary,
                )
            }
        }
    }
}
