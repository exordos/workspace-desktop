package com.exordos.workspace.android.mail

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.messageResource
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.MailFolderEntry
import uniffi.workspace_android.SectionWriteException

internal data class WorkspaceMailFolderTarget(val mailboxId: String?, val label: String)

/** Удерживает UUID и точное имя при неопределённом ответе, пока открыт этот вход. */
internal class WorkspaceMailFolderCreation {
    var target by mutableStateOf<WorkspaceMailFolderTarget?>(null)
        private set
    var name by mutableStateOf("")
        private set
    var busy by mutableStateOf(false)
        private set
    var unknown by mutableStateOf(false)
        private set
    var problem by mutableStateOf<Int?>(null)
        private set
    var result by mutableStateOf<MailFolderEntry?>(null)
        private set
    private var id: String? = null

    fun choose(value: WorkspaceMailFolderTarget) {
        if (busy || unknown) return
        if (target?.mailboxId != value.mailboxId) id = null
        target = value
        problem = null
    }

    fun type(value: String) {
        if (busy || unknown || value.codePointCount(0, value.length) > 256) return
        if (name.trim() != value.trim()) id = null
        name = value
        problem = null
    }

    fun start(scope: CoroutineScope, authorized: () -> Boolean, create: suspend (String, String?, String) -> MailFolderEntry) {
        val mailbox = target ?: return
        val title = name.trim().takeIf(String::isNotEmpty) ?: return
        if (busy || !authorized()) return
        val requestedId = id ?: UUID.randomUUID().toString().also { id = it }
        busy = true
        problem = null
        scope.launch {
            try {
                if (!authorized()) return@launch
                val confirmed = create(requestedId, mailbox.mailboxId, title)
                ensureActive()
                if (authorized() && confirmed.id == requestedId && confirmed.mailboxId == mailbox.mailboxId) {
                    result = confirmed
                    clearInput()
                } else if (authorized()) {
                    unknown = true
                    problem = R.string.mail_folder_verify_failed
                }
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (authorized()) {
                    if (issue is SectionWriteException.UnknownOutcome || issue is SectionWriteException.Unavailable) {
                        unknown = true
                    }
                    problem = issue.messageResource()
                }
            } finally {
                busy = false
            }
        }
    }

    fun dismiss() {
        if (!busy && !unknown) clearInput()
    }

    fun consumeResult() { result = null }

    private fun clearInput() {
        target = null
        name = ""
        problem = null
        unknown = false
        id = null
    }
}

@Composable
internal fun WorkspaceMailFolderCreationDialog(
    state: WorkspaceMailFolderCreation,
    targets: List<WorkspaceMailFolderTarget>,
    onCreate: () -> Unit,
    onClose: () -> Unit,
) {
    AlertDialog(
        modifier = Modifier.testTag("mailCreateFolderDialog"),
        onDismissRequest = { if (!state.busy) onClose() },
        title = { Text(stringResource(R.string.mail_folder_new)) },
        text = {
            Column(Modifier.heightIn(max = 420.dp).verticalScroll(rememberScrollState())) {
                val chosen = state.target
                if (state.unknown && chosen != null) {
                    Text(chosen.label, color = WorkspaceSecondary)
                } else {
                    Text(stringResource(R.string.mail_folder_mailbox), color = WorkspaceSecondary)
                    for (target in targets) {
                        TextButton(
                            { state.choose(target) }, enabled = !state.busy,
                            modifier = Modifier.testTag("mailFolderTarget-${target.mailboxId.orEmpty()}"),
                        ) {
                            Text(if (chosen == target) "✓ ${target.label}" else target.label)
                        }
                    }
                }
                OutlinedTextField(
                    state.name, state::type, enabled = !state.busy && !state.unknown,
                    label = { Text(stringResource(R.string.mail_folder_name)) },
                    singleLine = true,
                    modifier = Modifier.testTag("mailFolderName"),
                )
                if (state.busy) CircularProgressIndicator()
                state.problem?.let { Text(stringResource(it), color = WorkspaceError) }
            }
        },
        confirmButton = {
            val chosen = state.target
            TextButton(
                onCreate, enabled = !state.busy && chosen != null && state.name.isNotBlank() &&
                    (state.unknown || chosen in targets),
                modifier = Modifier.testTag("mailConfirmCreateFolder"),
            ) {
                Text(stringResource(if (state.unknown) R.string.mail_folder_retry_same else R.string.mail_folder_create))
            }
        },
        dismissButton = {
            TextButton(onClose, enabled = !state.busy) { Text(stringResource(R.string.mail_action_cancel)) }
        },
    )
}
