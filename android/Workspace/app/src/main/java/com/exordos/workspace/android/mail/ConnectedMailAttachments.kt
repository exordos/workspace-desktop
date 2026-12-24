package com.exordos.workspace.android.mail

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import android.text.format.Formatter
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.ConnectedWorkspaceAttachmentPreview
import com.exordos.workspace.android.shell.CoreWorkspacePreview
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceInput
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.canPreviewWorkspaceAttachment
import com.exordos.workspace.android.shell.rememberWorkspaceDocumentExport
import com.exordos.workspace.android.shell.saveWorkspaceAttachment
import java.io.IOException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.AttachmentException
import uniffi.workspace_android.MailAttachmentRoute
import uniffi.workspace_android.WorkspaceAttachmentInfo

/** Подписывает системный выбор точным вложением на время показа открытой карточки. */
@Composable
internal fun ConnectedMailAttachments(
    load: suspend () -> List<WorkspaceAttachmentInfo>,
    createRoute: () -> MailAttachmentRoute,
    isCurrent: () -> Boolean,
    revision: Int = 0,
    disabled: Boolean = false,
    compact: Boolean = false,
    onRemove: ((WorkspaceAttachmentInfo) -> Unit)? = null,
    allowPreview: Boolean = false,
) {
    val resolver = LocalContext.current.contentResolver
    val scope = rememberCoroutineScope()
    var pending by rememberSaveable { mutableStateOf<String?>(null) }
    var working by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf<Int?>(null) }
    var saving by remember { mutableStateOf<Job?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    var route by remember { mutableStateOf<MailAttachmentRoute?>(null) }
    var filePreview by remember(route) { mutableStateOf<WorkspaceAttachmentInfo?>(null) }
    DisposableEffect(attempt) {
        val acquired = try {
            createRoute()
        } catch (_: AttachmentException) {
            failure = R.string.mail_attachments_load_failed
            null
        }
        route = acquired
        onDispose {
            acquired?.let { handle -> try { handle.stop() } finally { handle.close() } }
        }
    }
    val rows by produceState<List<WorkspaceAttachmentInfo>?>(null, revision, attempt) {
        value = null
        try {
            value = load()
        } catch (_: AttachmentException) {
            ensureActive()
            failure = R.string.mail_attachments_load_failed
        }
    }
    val save = rememberWorkspaceDocumentExport { document ->
        val selected = pending
        val source = route
        pending = null
        if (document != null && selected != null && source != null && isCurrent()) {
            working = true
            saving = scope.launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    saveWorkspaceAttachment(resolver, document, isCurrent) { source.openAttachment(selected) }
                } catch (_: AttachmentException) {
                    ensureActive()
                    failure = R.string.mail_attachment_save_failed
                } catch (_: IOException) {
                    ensureActive()
                    failure = R.string.mail_attachment_save_failed
                } catch (_: SecurityException) {
                    ensureActive()
                    failure = R.string.mail_attachment_save_failed
                } finally {
                    working = false
                }
            }
            true
        } else false
    }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (working) {
            TextButton(onClick = { saving?.cancel(); attempt++ }, modifier = Modifier.testTag("mailCancelAttachmentSave")) {
                Text(stringResource(R.string.mail_attachment_cancel))
            }
        }
        val enabled = !disabled && !working && pending == null && route != null
        val requestSave: (WorkspaceAttachmentInfo) -> Unit = { row ->
            if (!disabled && !working && pending == null && route != null) {
                pending = row.id
                failure = null
                save(row)
            }
        }
        fun preview(row: WorkspaceAttachmentInfo): (() -> Unit)? =
            if (allowPreview && enabled && canPreviewWorkspaceAttachment(row)) {
                { if (isCurrent()) filePreview = row }
            } else null
        if (compact) {
            LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                items(rows.orEmpty(), key = { it.id }) { row ->
                    WorkspaceMailAttachmentRow(row, enabled, { requestSave(row) },
                        onRemove = onRemove?.let { remove -> { remove(row) } }, modifier = Modifier.width(268.dp),
                        onPreview = preview(row))
                }
            }
        } else {
            for (row in rows.orEmpty()) {
                WorkspaceMailAttachmentRow(
                    row, enabled, { requestSave(row) }, onRemove?.let { remove -> { remove(row) } },
                    onPreview = preview(row),
                )
            }
        }
        failure?.let { message ->
            Text(stringResource(message), color = WorkspaceSecondary, style = WorkspaceCaption)
            if (message == R.string.mail_attachments_load_failed) {
                TextButton(onClick = { failure = null; attempt++ }) { Text(stringResource(R.string.mail_attachments_retry)) }
            }
        }
    }
    val selectedPreview = filePreview
    val currentRoute = route
    if (selectedPreview != null && currentRoute != null) {
        key(currentRoute, selectedPreview.id) {
            ConnectedWorkspaceAttachmentPreview(
                file = selectedPreview,
                isCurrent = { isCurrent() && route === currentRoute && filePreview == selectedPreview },
                open = { CoreWorkspacePreview(currentRoute.openAttachmentPreview(selectedPreview.id)) },
                onClose = { filePreview = null },
            )
        }
    }
}

@Composable
internal fun WorkspaceMailAttachmentRow(
    info: WorkspaceAttachmentInfo,
    enabled: Boolean,
    onSave: () -> Unit,
    onRemove: (() -> Unit)? = null,
    modifier: Modifier = Modifier,
    onPreview: (() -> Unit)? = null,
) {
    val context = LocalContext.current
    Row(modifier.fillMaxWidth().background(WorkspaceInput, RoundedCornerShape(8.dp)).padding(start = 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
            Text(info.name, color = WorkspaceText, style = WorkspaceBody, maxLines = 2, overflow = TextOverflow.Ellipsis)
            val size = info.sizeBytes?.takeIf { it <= Long.MAX_VALUE.toULong() }
                ?.let { Formatter.formatShortFileSize(context, it.toLong()) }
            val extension = info.name.substringAfterLast('.', "").takeIf { it.length in 1..8 }
            val caption = listOfNotNull(extension?.uppercase(java.util.Locale.ROOT) ?: info.contentType, size).joinToString(" · ")
            if (caption.isNotEmpty()) Text(caption, color = WorkspaceSecondary, style = WorkspaceCaption, maxLines = 1,
                overflow = TextOverflow.Ellipsis)
        }
        Column {
            if (onPreview != null) TextButton(
                onClick = onPreview, enabled = enabled, modifier = Modifier.testTag("mailPreviewAttachment-${info.id}"),
            ) {
                Text(stringResource(R.string.workspace_preview_open))
            }
            TextButton(onClick = onSave, enabled = enabled, modifier = Modifier.testTag("mailSaveAttachment-${info.id}")) {
                Text(stringResource(R.string.mail_attachment_save))
            }
        }
        if (onRemove != null) {
            TextButton(onClick = onRemove, enabled = enabled, modifier = Modifier.testTag("mailRemoveAttachment-${info.id}")) {
                Text(stringResource(R.string.mail_attachment_remove))
            }
        }
    }
}
