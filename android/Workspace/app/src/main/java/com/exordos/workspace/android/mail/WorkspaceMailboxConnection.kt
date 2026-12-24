package com.exordos.workspace.android.mail

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.messageResource
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.MailConnectionAttempt
import uniffi.workspace_android.MailConnectionEndpoint
import uniffi.workspace_android.MailConnectionTls
import uniffi.workspace_android.MailMailboxEntry
import uniffi.workspace_android.SectionWriteException

/** Удерживает исходный UUID и настройки попытки в пределах одного активного входа. */
internal class WorkspaceMailboxConnection {
    var pending by mutableStateOf<MailConnectionAttempt?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    var canResubmit by mutableStateOf(false)
        private set
    var problem by mutableStateOf<Int?>(null)
        private set
    var result by mutableStateOf<MailMailboxEntry?>(null)
        private set

    fun submit(
        scope: CoroutineScope,
        authorized: () -> Boolean,
        attempt: MailConnectionAttempt,
        password: String,
        connect: suspend (MailConnectionAttempt, String) -> MailMailboxEntry,
    ) {
        val existing = pending
        if (existing != null && (!canResubmit || existing != attempt)) return
        run(scope, authorized, attempt, verifying = false) { connect(attempt, password) }
    }

    fun verify(
        scope: CoroutineScope,
        authorized: () -> Boolean,
        confirm: suspend (MailConnectionAttempt) -> MailMailboxEntry,
    ) {
        val attempt = pending ?: return
        run(scope, authorized, attempt, verifying = true) { confirm(attempt) }
    }

    private fun run(
        scope: CoroutineScope,
        authorized: () -> Boolean,
        attempt: MailConnectionAttempt,
        verifying: Boolean,
        operation: suspend () -> MailMailboxEntry,
    ) {
        if (busy || !authorized()) return
        val recovering = pending != null
        pending = attempt
        busy = true
        problem = null
        scope.launch {
            try {
                if (!authorized()) return@launch
                val confirmed = operation()
                ensureActive()
                if (authorized()) {
                    clearAttempt()
                    result = confirmed
                }
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (!authorized()) return@launch
                val missing = verifying && issue is SectionWriteException.NotFound
                val conflict = issue is SectionWriteException.Conflict
                if (conflict || (!recovering && issue !is SectionWriteException.UnknownOutcome)) {
                    clearAttempt()
                } else {
                    canResubmit = missing || (canResubmit && issue is SectionWriteException.InvalidInput)
                }
                problem = when {
                    missing -> R.string.mailbox_connection_unconfirmed
                    conflict -> R.string.mailbox_connection_conflict
                    issue is SectionWriteException.UnknownOutcome -> R.string.mailbox_connection_unknown
                    else -> issue.messageResource()
                }
            } finally {
                busy = false
            }
        }
    }

    fun dismiss() {
        if (pending == null) problem = null
    }

    fun consumeResult() { result = null }

    fun close() {
        clearAttempt()
        result = null
        busy = false
    }

    private fun clearAttempt() {
        pending = null
        canResubmit = false
        problem = null
    }
}

private data class MailConnectionServerFields(val host: String, val port: String, val tls: MailConnectionTls) {
    fun endpoint(): MailConnectionEndpoint? {
        val server = host.trim().takeIf(String::isNotEmpty) ?: return null
        val number = port.toUShortOrNull()?.takeIf { it > 0u } ?: return null
        return MailConnectionEndpoint(server, number, tls)
    }
}

@Composable
internal fun WorkspaceMailboxConnectionDialog(
    state: WorkspaceMailboxConnection,
    onSubmit: (MailConnectionAttempt, String) -> Unit,
    onVerify: () -> Unit,
    onClose: () -> Unit,
) {
    var email by remember { mutableStateOf("") }
    var username by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    var imap by remember { mutableStateOf(MailConnectionServerFields("", "993", MailConnectionTls.IMPLICIT)) }
    var smtp by remember { mutableStateOf(MailConnectionServerFields("", "587", MailConnectionTls.START_TLS)) }
    val focus = LocalFocusManager.current
    DisposableEffect(Unit) { onDispose { password = "" } }

    val pending = state.pending
    val incoming = imap.endpoint()
    val outgoing = smtp.endpoint()
    val address = email.trim()
    val canConnect = address.contains('@') && incoming != null && outgoing != null
    fun send(attempt: MailConnectionAttempt) {
        focus.clearFocus()
        val submittedPassword = password
        password = ""
        onSubmit(attempt, submittedPassword)
    }
    fun close() {
        password = ""
        onClose()
    }

    AlertDialog(
        modifier = Modifier.testTag("mailboxConnectionDialog"),
        onDismissRequest = { if (!state.busy) close() },
        title = { Text(stringResource(R.string.mailbox_connection_title)) },
        text = {
            Column(
                Modifier.heightIn(max = 480.dp).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (pending == null) {
                    MailboxConnectionField(
                        email, { email = it }, R.string.mailbox_connection_email,
                        KeyboardType.Email, "mailboxConnectionEmail",
                    )
                    MailboxConnectionField(
                        username, { username = it }, R.string.mailbox_connection_username,
                        KeyboardType.Ascii, "mailboxConnectionUsername",
                    )
                } else {
                    Text(pending.email, style = WorkspaceLabel)
                }
                if (pending == null || state.canResubmit) {
                    MailboxConnectionField(
                        password, { password = it }, R.string.mailbox_connection_password,
                        KeyboardType.Password, "mailboxConnectionPassword", enabled = !state.busy,
                    )
                }
                if (pending == null) {
                    MailboxConnectionServer(
                        R.string.mailbox_connection_imap, imap, { imap = it }, "mailboxConnectionImap",
                    )
                    MailboxConnectionServer(
                        R.string.mailbox_connection_smtp, smtp, { smtp = it }, "mailboxConnectionSmtp",
                    )
                }
                if (state.busy) CircularProgressIndicator()
                state.problem?.let {
                    Text(stringResource(it), color = WorkspaceError, modifier = Modifier.testTag("mailboxConnectionProblem"))
                }
                if (pending != null && state.canResubmit) {
                    TextButton(
                        { send(pending) }, enabled = !state.busy && password.isNotEmpty(),
                        modifier = Modifier.testTag("mailboxConnectionResubmit"),
                    ) {
                        Text(stringResource(R.string.mailbox_connection_resubmit))
                    }
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = {
                    if (pending != null) {
                        password = ""
                        focus.clearFocus()
                        onVerify()
                    } else if (incoming != null && outgoing != null) {
                        send(
                            MailConnectionAttempt(
                                UUID.randomUUID().toString(), address, username.trim().ifEmpty { null },
                                incoming, outgoing,
                            ),
                        )
                    }
                },
                enabled = !state.busy && (pending != null || (canConnect && password.isNotEmpty())),
                modifier = Modifier.testTag("mailboxConnectionSubmit"),
            ) {
                Text(stringResource(if (pending == null) R.string.mailbox_connection_connect else R.string.mailbox_connection_verify))
            }
        },
        dismissButton = {
            TextButton(::close, enabled = !state.busy, modifier = Modifier.testTag("mailboxConnectionClose")) {
                Text(stringResource(if (pending == null) R.string.mail_action_cancel else R.string.mailbox_connection_close))
            }
        },
    )
}

@Composable
private fun MailboxConnectionServer(
    @StringRes label: Int,
    fields: MailConnectionServerFields,
    onChange: (MailConnectionServerFields) -> Unit,
    tag: String,
) {
    Text(stringResource(label), style = WorkspaceLabel)
    MailboxConnectionField(
        fields.host, { onChange(fields.copy(host = it)) },
        R.string.mailbox_connection_server, KeyboardType.Uri, "${tag}Host",
    )
    MailboxConnectionField(
        fields.port, { onChange(fields.copy(port = it)) },
        R.string.mailbox_connection_port, KeyboardType.Number, "${tag}Port",
    )
    Text(stringResource(R.string.mailbox_connection_encryption), style = WorkspaceLabel)
    Row(Modifier.selectableGroup(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        for (mode in MailConnectionTls.entries) {
            val modeLabel = when (mode) {
                MailConnectionTls.IMPLICIT -> R.string.mailbox_connection_tls
                MailConnectionTls.START_TLS -> R.string.mailbox_connection_starttls
            }
            val selected = fields.tls == mode
            Row(
                Modifier.heightIn(min = 48.dp).selectable(selected, role = Role.RadioButton) {
                    onChange(fields.copy(tls = mode))
                },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                RadioButton(selected, onClick = null)
                Text(stringResource(modeLabel))
            }
        }
    }
}

@Composable
private fun MailboxConnectionField(
    value: String,
    onChange: (String) -> Unit,
    @StringRes label: Int,
    keyboardType: KeyboardType,
    tag: String,
    enabled: Boolean = true,
) {
    OutlinedTextField(
        value, onChange,
        modifier = Modifier.fillMaxWidth().testTag(tag),
        enabled = enabled,
        label = { Text(stringResource(label)) },
        singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = keyboardType, autoCorrectEnabled = false),
        visualTransformation = if (keyboardType == KeyboardType.Password) PasswordVisualTransformation() else VisualTransformation.None,
    )
}
