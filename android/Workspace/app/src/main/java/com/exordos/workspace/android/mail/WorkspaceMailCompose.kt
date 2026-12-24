package com.exordos.workspace.android.mail

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLeaveEditorDialog
import com.exordos.workspace.android.shell.WorkspaceSectionHeader

data class MailSenderOption(val id: String, val label: String)

data class MailComposeText(
    val to: String = "",
    val cc: String = "",
    val bcc: String = "",
    val subject: String = "",
    val body: String = "",
)

/** Нативная форма черновика. Отправка и сохранение принимает владелец подтверждённого ящика. */
@Composable
fun WorkspaceMailCompose(
    value: MailComposeText,
    senders: List<MailSenderOption>,
    selectedSenderId: String?,
    canChangeSender: Boolean,
    busy: Boolean,
    error: String?,
    onValueChange: (MailComposeText) -> Unit,
    onSender: (String) -> Unit,
    onSave: (() -> Unit)?,
    onSend: (() -> Unit)?,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    locked: Boolean = false,
    checkingSend: Boolean = false,
    confirmLeave: Boolean = false,
    uncertainExit: Boolean = false,
    attachments: (@Composable () -> Unit)? = null,
) {
    var leaving by remember { mutableStateOf(false) }
    fun requestBack() {
        if (busy) return
        if (confirmLeave || uncertainExit) leaving = true else onBack()
    }
    BackHandler(onBack = ::requestBack)
    Column(modifier.fillMaxSize().testTag("workspaceMailCompose")) {
        WorkspaceSectionHeader(
            stringResource(R.string.mail_compose),
            leading = {
                TextButton(onClick = ::requestBack, enabled = !busy, modifier = Modifier.testTag("mailComposeBack")) {
                    Text(stringResource(R.string.mail_back))
                }
            },
        )
        Column(
            Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            MailFromField(
                senders, selectedSenderId, enabled = !busy && canChangeSender, onSelect = onSender,
            )
            ComposeInput(R.string.mail_compose_to, value.to, busy || locked, "mailComposeTo") { onValueChange(value.copy(to = it)) }
            ComposeInput(R.string.mail_compose_cc, value.cc, busy || locked, "mailComposeCc") { onValueChange(value.copy(cc = it)) }
            ComposeInput(R.string.mail_compose_bcc, value.bcc, busy || locked, "mailComposeBcc") { onValueChange(value.copy(bcc = it)) }
            ComposeInput(R.string.mail_compose_subject, value.subject, busy || locked, "mailComposeSubject") { onValueChange(value.copy(subject = it)) }
            attachments?.invoke()
            OutlinedTextField(
                value.body,
                { onValueChange(value.copy(body = it)) },
                modifier = Modifier.fillMaxWidth().testTag("mailComposeBody"),
                enabled = !busy && !locked,
                label = { Text(stringResource(R.string.mail_compose_body)) },
                minLines = 4,
            )
            error?.let { Text(it, color = WorkspaceError) }
        }
        Row(
            Modifier.fillMaxWidth().padding(12.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (busy) CircularProgressIndicator(Modifier.size(24.dp))
            if (onSave != null) {
                TextButton(onClick = onSave, enabled = !busy, modifier = Modifier.testTag("mailComposeSave")) {
                    Text(stringResource(R.string.mail_compose_save))
                }
            }
            if (onSend != null) {
                val hasRecipients = value.to.isNotBlank() || value.cc.isNotBlank() || value.bcc.isNotBlank()
                Button(onClick = onSend, enabled = !busy && (hasRecipients || checkingSend), modifier = Modifier.testTag("mailComposeSend")) {
                    Text(stringResource(if (checkingSend) R.string.mail_delivery_check else R.string.mail_compose_send))
                }
            }
        }
    }
    if (leaving) {
        WorkspaceLeaveEditorDialog(
            uncertain = uncertainExit,
            onContinueEditing = { leaving = false },
            onLeave = {
                leaving = false
                onBack()
            },
            onSave = onSave?.let { save ->
                {
                    leaving = false
                    save()
                }
            },
        )
    }
}

@Composable
private fun MailFromField(
    options: List<MailSenderOption>,
    selectedId: String?,
    enabled: Boolean,
    onSelect: (String) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    val selected = options.firstOrNull { it.id == selectedId }?.label
    Box {
        TextButton(onClick = { expanded = true }, enabled = enabled, modifier = Modifier.testTag("mailComposeSender")) {
            Text(selected?.let { stringResource(R.string.mail_compose_from, it) } ?: stringResource(R.string.mail_compose_select_sender))
        }
        DropdownMenu(expanded = expanded && enabled, onDismissRequest = { expanded = false }) {
            for (sender in options) {
                DropdownMenuItem(
                    text = { Text(sender.label) },
                    onClick = {
                        expanded = false
                        onSelect(sender.id)
                    },
                )
            }
        }
    }
}

@Composable
private fun ComposeInput(
    label: Int,
    value: String,
    busy: Boolean,
    tag: String,
    onChange: (String) -> Unit,
) {
    OutlinedTextField(
        value,
        onChange,
        modifier = Modifier.fillMaxWidth().testTag(tag),
        enabled = !busy,
        label = { Text(stringResource(label)) },
        singleLine = true,
    )
}
