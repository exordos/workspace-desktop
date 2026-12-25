package com.exordos.workspace.android.mail

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceDivider
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceLeaveEditorDialog
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceText
import uniffi.workspace_android.mailDraftHasSendableContent

/** Ящик, который Core подтвердил для отправки из этого редактора. */
data class MailSenderOption(val id: String, val label: String)

/** Ввод редактора, который остаётся в текущем показе аккаунта до закрытия. */
data class MailComposeText(
    val to: MailRecipientInput = MailRecipientInput(),
    val cc: MailRecipientInput = MailRecipientInput(),
    val bcc: MailRecipientInput = MailRecipientInput(),
    val subject: String = "",
    val body: String = "",
) {
    /** Собирает значения для проверки Core, независимо от раскрытия копий. */
    fun recipientAddresses(): List<String> = to.addressesForWrite() + cc.addressesForWrite() + bcc.addressesForWrite()
}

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
    onAttach: (() -> Unit)? = null,
    onAttachImage: (() -> Unit)? = null,
    canAttach: Boolean = true,
    hasSavedDraft: Boolean = false,
    retryingSave: Boolean = false,
    resumingSend: Boolean = false,
    @StringRes title: Int = R.string.mail_compose_title_new,
) {
    val hasCopies = value.cc != MailRecipientInput() || value.bcc != MailRecipientInput()
    var copiesExpanded by rememberSaveable { mutableStateOf(hasCopies) }
    var leaving by rememberSaveable { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val enabled = !busy && !locked
    val recipients = remember(value.to, value.cc, value.bcc) { value.recipientAddresses() }
    // Для проверки наличия тела Core достаточно одной буквы или цифры. Для остальных текстов он проверяет ввод целиком.
    val bodyForReadiness = remember(value.body) { value.body.firstOrNull(Char::isLetterOrDigit)?.toString() ?: value.body }
    val canSend = remember(recipients, bodyForReadiness, checkingSend, onSend != null) {
        checkingSend || (onSend != null && mailDraftHasSendableContent(recipients, bodyForReadiness))
    }
    val readinessHint = if (onSend != null && !canSend && !busy) {
        when {
            recipients.isNotEmpty() -> R.string.mail_compose_missing_body
            value.body.isNotBlank() -> R.string.mail_compose_missing_recipient
            else -> null
        }
    } else null
    fun requestBack() {
        if (busy) return
        focus.clearFocus()
        if (confirmLeave || uncertainExit) leaving = true else onBack()
    }
    BackHandler(onBack = ::requestBack)

    Column(modifier.fillMaxSize().testTag("workspaceMailCompose")) {
        MailComposeHeader(
            title = stringResource(title),
            cancelEnabled = !busy,
            sendEnabled = !busy && canSend,
            sendLabel = stringResource(when {
                checkingSend -> R.string.mail_delivery_check
                resumingSend -> R.string.mail_compose_resume_send
                else -> R.string.mail_compose_send
            }),
            onCancel = ::requestBack,
            onSend = onSend?.let { send -> { focus.clearFocus(); send() } },
            showReadinessHint = !canSend && !busy,
        )
        if (error != null || busy) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 6.dp)
                    .testTag("mailComposeStatus").semantics { liveRegion = LiveRegionMode.Polite },
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (busy) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                Text(
                    error ?: stringResource(R.string.mail_compose_working),
                    color = if (error != null) WorkspaceError else WorkspaceSecondary,
                    style = WorkspaceCaption,
                )
            }
        } else if (readinessHint != null) {
            Text(
                stringResource(readinessHint),
                Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, bottom = 8.dp)
                    .testTag("mailComposeReadinessHint").semantics { liveRegion = LiveRegionMode.Polite },
                color = WorkspaceSecondary,
                style = WorkspaceCaption,
            )
        }
        Column(
            Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState())
                .padding(start = 12.dp, end = 12.dp, top = 8.dp),
        ) {
            val selected = senders.firstOrNull { it.id == selectedSenderId }?.label
            if (selected != null && (senders.size > 1 || !canChangeSender)) {
                MailFromField(
                    senders, selected, enabled && canChangeSender && senders.size > 1, onSender,
                )
            }
            MailRecipientField(R.string.mail_compose_to, "mailComposeTo", value.to, enabled) {
                onValueChange(value.copy(to = it))
            }
            HorizontalDivider(color = WorkspaceDivider)
            MailComposerTextField(value.subject, { onValueChange(value.copy(subject = it)) },
                R.string.mail_compose_subject, enabled, "mailComposeSubject", singleLine = true)
            HorizontalDivider(color = WorkspaceDivider)
            MailComposerTextAction(
                label = stringResource(if (copiesExpanded) R.string.mail_compose_hide_copies else R.string.mail_compose_show_copies),
                enabled = true, color = WorkspaceSecondary, tag = "mailComposeCopies",
                alignment = Alignment.CenterStart,
            ) { copiesExpanded = !copiesExpanded }
            if (copiesExpanded) {
                MailRecipientField(R.string.mail_compose_cc, "mailComposeCc", value.cc, enabled) {
                    onValueChange(value.copy(cc = it))
                }
                MailRecipientField(R.string.mail_compose_bcc, "mailComposeBcc", value.bcc, enabled) {
                    onValueChange(value.copy(bcc = it))
                }
            }
            HorizontalDivider(color = WorkspaceDivider)
            MailComposeTools(onAttach, onAttachImage, canAttach && enabled, onSave, retryingSave, busy) { focus.clearFocus() }
            attachments?.invoke()
            HorizontalDivider(color = WorkspaceDivider)
            MailComposerTextField(value.body, { onValueChange(value.copy(body = it)) },
                R.string.mail_compose_body_hint, enabled, "mailComposeBody", singleLine = false)
        }
    }

    if (leaving) {
        WorkspaceLeaveEditorDialog(
            uncertain = uncertainExit,
            onContinueEditing = { leaving = false },
            onLeave = { leaving = false; onBack() },
            onSave = onSave?.let { save -> { leaving = false; save() } },
            description = if (hasSavedDraft && !uncertainExit) R.string.mail_compose_saved_leave_description else null,
        )
    }
}

/** Удерживает заголовок по центру и даёт действиям переноситься на узком экране. */
@Composable
private fun MailComposeHeader(
    title: String,
    cancelEnabled: Boolean,
    sendEnabled: Boolean,
    sendLabel: String,
    onCancel: () -> Unit,
    onSend: (() -> Unit)?,
    showReadinessHint: Boolean,
) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Box(Modifier.weight(1f)) {
            MailComposerTextAction(
                stringResource(R.string.mail_compose_cancel), cancelEnabled, WorkspaceSecondary, "mailComposeBack",
                Alignment.CenterStart, onClick = onCancel,
            )
        }
        Text(
            title, Modifier.weight(2f).semantics { heading() }, color = WorkspaceText,
            style = WorkspaceLabel.copy(fontSize = 16.sp), textAlign = TextAlign.Center,
        )
        Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
            if (onSend != null) {
                MailComposerTextAction(
                    sendLabel, sendEnabled, WorkspaceAccent, "mailComposeSend", Alignment.CenterEnd,
                    stateHint = if (showReadinessHint) stringResource(R.string.mail_compose_send_requirements) else null,
                    onClick = onSend,
                )
            }
        }
    }
}

/** Показывает адрес текущего ящика и открывает список, только когда возможна смена. */
@Composable
private fun MailFromField(options: List<MailSenderOption>, selected: String, enabled: Boolean, onSelect: (String) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    val label = stringResource(R.string.mail_compose_from, selected)
    if (!enabled) {
        Text(label, Modifier.padding(bottom = 8.dp), color = WorkspaceSecondary, style = WorkspaceCaption)
        return
    }
    Box {
        MailComposerTextAction(label, true, WorkspaceSecondary, "mailComposeSender", Alignment.CenterStart) { expanded = true }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            for (sender in options) {
                DropdownMenuItem(
                    text = { Text(sender.label, style = WorkspaceBody) },
                    onClick = { expanded = false; onSelect(sender.id) },
                    modifier = Modifier.testTag("mailComposeSender-" + sender.id),
                )
            }
        }
    }
}

/** Собирает доступные действия редактора отдельно от ввода и отправки. */
@Composable
private fun MailComposeTools(
    onAttach: (() -> Unit)?,
    onAttachImage: (() -> Unit)?,
    canAttach: Boolean,
    onSave: (() -> Unit)?,
    retryingSave: Boolean,
    busy: Boolean,
    clearFocus: () -> Unit,
) {
    if (onAttach == null && onAttachImage == null && onSave == null) return
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        if (onAttach != null) {
            MailComposeAttachmentAction(R.drawable.mail_compose_attach, R.string.mail_attachment_add, "mailAddAttachment", canAttach) {
                clearFocus()
                onAttach()
            }
        }
        if (onAttachImage != null) {
            MailComposeAttachmentAction(R.drawable.mail_compose_image, R.string.mail_compose_attach_image, "mailAddImage", canAttach) {
                clearFocus()
                onAttachImage()
            }
        }
        Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
            if (onSave != null) {
                MailComposerTextAction(
                    stringResource(if (retryingSave) R.string.mail_compose_retry_save else R.string.mail_compose_save),
                    !busy, WorkspaceAccent, "mailComposeSave", Alignment.CenterEnd,
                ) { clearFocus(); onSave() }
            }
        }
    }
}
