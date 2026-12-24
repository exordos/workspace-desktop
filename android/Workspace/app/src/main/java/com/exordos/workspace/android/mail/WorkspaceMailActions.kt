package com.exordos.workspace.android.mail

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.IconButton
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.readWorkspaceSection
import uniffi.workspace_android.MailDelivery
import uniffi.workspace_android.MailFolderEntry
import uniffi.workspace_android.MailFolderKind
import uniffi.workspace_android.MailMessageAction
import uniffi.workspace_android.MailMessageEntry

private enum class MailActionDialog { Move, Trash, Restore }

/** Меню из выбранной строки или карточки. Цели переноса поступают из Core. */
@Composable
internal fun WorkspaceMailActions(
    message: MailMessageEntry,
    folderKind: MailFolderKind,
    busy: Boolean,
    loadTargets: suspend () -> List<MailFolderEntry>,
    applyAction: (MailMessageAction) -> Unit,
) {
    var expanded by remember(message.id, message.folderId) { mutableStateOf(false) }
    var dialog by remember(message.id, message.folderId) { mutableStateOf<MailActionDialog?>(null) }
    val inTrash = folderKind == MailFolderKind.TRASH
    val inQueue = message.delivery == MailDelivery.QUEUED
    val title = stringResource(R.string.mail_actions)
    Box {
        IconButton(
            onClick = { expanded = true },
            enabled = !busy,
            modifier = Modifier.testTag("mailActions").semantics { contentDescription = title },
        ) { Text("⋮", style = WorkspaceBody) }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            fun pick(action: MailMessageAction) {
                expanded = false
                applyAction(action)
            }
            MailActionItem(
                if (message.unread) R.string.mail_mark_read else R.string.mail_mark_unread,
                "mailActionRead",
            ) { pick(MailMessageAction.Read(message.unread)) }
            MailActionItem(
                if (message.starred) R.string.mail_remove_star else R.string.mail_add_star,
                "mailActionStar",
            ) { pick(MailMessageAction.Star(!message.starred)) }
            if (!inQueue) {
                if (!inTrash) {
                    MailActionItem(R.string.mail_move, "mailActionMove") {
                        expanded = false
                        dialog = MailActionDialog.Move
                    }
                }
                when {
                    inTrash -> MailActionItem(R.string.mail_restore, "mailActionRestore") {
                        expanded = false
                        dialog = MailActionDialog.Restore
                    }
                    folderKind != MailFolderKind.UNKNOWN -> MailActionItem(R.string.mail_trash, "mailActionTrash") {
                        expanded = false
                        dialog = MailActionDialog.Trash
                    }
                }
            }
        }
    }

    when (dialog) {
        MailActionDialog.Move -> MailMoveDialog(loadTargets, onDismiss = { dialog = null }) { folder ->
            dialog = null
            applyAction(MailMessageAction.Move(folder.id))
        }
        MailActionDialog.Trash, MailActionDialog.Restore -> {
            val restore = dialog == MailActionDialog.Restore
            val label = if (restore) R.string.mail_restore else R.string.mail_trash
            AlertDialog(
                onDismissRequest = { dialog = null },
                title = { Text(stringResource(label)) },
                text = { Text(stringResource(
                    if (restore) R.string.mail_restore_prompt else R.string.mail_trash_prompt,
                    message.subject.ifBlank { stringResource(R.string.mail_no_subject) },
                )) },
                confirmButton = {
                    TextButton(onClick = {
                        dialog = null
                        applyAction(if (restore) MailMessageAction.Restore else MailMessageAction.Trash)
                    }, modifier = Modifier.testTag("mailConfirmAction")) { Text(stringResource(label)) }
                },
                dismissButton = { TextButton(onClick = { dialog = null }) { Text(stringResource(R.string.mail_action_cancel)) } },
            )
        }
        null -> Unit
    }
}

@Composable
private fun MailActionItem(@StringRes label: Int, tag: String, onClick: () -> Unit) {
    DropdownMenuItem(
        text = { Text(stringResource(label)) },
        onClick = onClick,
        modifier = Modifier.testTag(tag),
    )
}

@Composable
private fun MailMoveDialog(
    loadTargets: suspend () -> List<MailFolderEntry>,
    onDismiss: () -> Unit,
    onMove: (MailFolderEntry) -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    var selectedId by remember(attempt) { mutableStateOf<String?>(null) }
    val state by produceState<SectionRead<List<MailFolderEntry>>>(SectionRead.Loading, attempt) {
        value = SectionRead.Loading
        value = readWorkspaceSection { loadTargets().filter { it.kind != MailFolderKind.TRASH } }
    }
    val target = (state as? SectionRead.Data)?.value?.firstOrNull { it.id == selectedId }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.mail_move)) },
        text = {
            when (val input = state) {
                SectionRead.Loading -> CircularProgressIndicator(Modifier.testTag("mailMoveLoading"))
                is SectionRead.Failed -> Column {
                    val message = when (input.problem) {
                        SectionProblem.Stale -> R.string.workspace_section_stale
                        SectionProblem.Denied -> R.string.workspace_section_denied
                        SectionProblem.NotFound -> R.string.workspace_section_not_found
                        else -> R.string.mail_move_failed
                    }
                    Text(stringResource(message), color = WorkspaceSecondary)
                    if (input.problem == SectionProblem.Unavailable) {
                        TextButton(onClick = { attempt++ }) { Text(stringResource(R.string.mail_retry)) }
                    }
                }
                is SectionRead.Data -> if (input.value.isEmpty()) {
                    Text(stringResource(R.string.mail_move_empty))
                } else {
                    LazyColumn(Modifier.heightIn(max = 320.dp).fillMaxWidth()) {
                        items(input.value, key = { folder -> folder.id }) { folder ->
                            val isSelected = folder.id == selectedId
                            TextButton(
                                onClick = { selectedId = folder.id },
                                modifier = Modifier.fillMaxWidth().testTag("mailMoveTarget-${folder.id}")
                                    .semantics { selected = isSelected },
                            ) {
                                RadioButton(selected = isSelected, onClick = null)
                                Text(folder.title)
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = { target?.let(onMove) },
                enabled = target != null,
                modifier = Modifier.testTag("mailConfirmMove"),
            ) { Text(stringResource(R.string.mail_move)) }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.mail_action_cancel)) } },
    )
}

internal fun MailMessageAction.changesFolder(): Boolean = when (this) {
    is MailMessageAction.Move, MailMessageAction.Trash, MailMessageAction.Restore -> true
    is MailMessageAction.Read, is MailMessageAction.Star -> false
}
