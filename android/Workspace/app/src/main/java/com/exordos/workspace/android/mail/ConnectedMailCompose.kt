package com.exordos.workspace.android.mail

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.stringResource
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceSectionLoading
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.messageResource
import java.util.UUID
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.MailComposeFields
import uniffi.workspace_android.MailDelivery
import uniffi.workspace_android.MailDraftReference
import uniffi.workspace_android.MailReplyMode
import uniffi.workspace_android.MailSenderEntry
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile

internal sealed interface MailEditorRoute {
    data object New : MailEditorRoute
    data class Reply(
        val folderId: String,
        val messageId: String,
        val mailboxId: String?,
        val mode: MailReplyMode,
    ) : MailEditorRoute
    data class Saved(
        val mailboxId: String?,
        val folderId: String,
        val draftId: String,
        val senderLabel: String?,
        val readOnly: Boolean,
    ) : MailEditorRoute
}

internal data class MailEditorOpening(
    val senders: List<MailSenderEntry>,
    val selected: MailSenderEntry,
    val fields: MailComposeFields?,
    val reference: MailDraftReference? = null,
    val draftId: String? = null,
)

/** Обычный черновик и подготовка ответа/пересылки по данным Mail FFI. */
@Composable
internal fun ConnectedMailCompose(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    route: MailEditorRoute,
    editors: WorkspaceEditingSession,
) {
    val retained = editors.mailDraft
    if (retained != null) {
        EditableMailDraft(retained, editors)
        return
    }
    var attempt by remember { mutableIntStateOf(0) }
    val opening by produceState<SectionRead<Pair<MailComposeFields, ULong>>>(SectionRead.Loading, route, attempt) {
        value = SectionRead.Loading
        var acquired: MailDraftReference? = null
        try {
            if (route is MailEditorRoute.Saved) {
                val draft = withContext(NonCancellable) {
                    profile.reopenMailDraft(owner, generation, route.mailboxId, route.draftId).also {
                        acquired = it.reference
                    }
                }
                ensureActive()
                val reference = acquired
                val mailbox = draft.mailboxId
                if (draft.folderId != route.folderId) {
                    value = SectionRead.Failed(SectionProblem.NotFound)
                } else if (route.opensReadOnly(draft.canSend, reference != null) || reference == null || mailbox == null) {
                    value = SectionRead.Data(draft.fields to draft.attachmentCount)
                } else {
                    val sender = MailSenderEntry(mailbox, draft.folderId, route.senderLabel.orEmpty())
                    val state = MailDraftEditorState(MailEditorOpening(listOf(sender), sender, draft.fields, reference, draft.id), route)
                    acquired = null
                    editors.retainMail(route, state)
                }
            } else {
                val senders = profile.loadMailSenders(owner, generation)
                val reply = route as? MailEditorRoute.Reply
                val matching = senders.firstOrNull { it.mailboxId == reply?.mailboxId }
                val selected = if (reply == null || reply.mode == MailReplyMode.FORWARD) matching ?: senders.firstOrNull()
                else matching
                if (selected == null) {
                    value = SectionRead.Failed(SectionProblem.Denied)
                } else {
                    val fields = reply?.let {
                        profile.prepareMailReply(owner, generation, it.folderId, it.messageId, selected.mailboxId, it.mode)
                    }
                    ensureActive()
                    editors.retainMail(route, MailDraftEditorState(MailEditorOpening(senders, selected, fields), route))
                }
            }
        } catch (issue: SectionWriteException) {
            ensureActive()
            value = SectionRead.Failed(issue.toReadProblem())
        } finally {
            acquired?.close()
        }
    }
    when (val result = opening) {
        SectionRead.Loading -> WorkspaceSectionLoading(editors::closeMail)
        is SectionRead.Failed -> WorkspaceSectionProblem(
            R.string.workspace_section_mail, result.problem, onRetry = { attempt++ }, onBack = editors::closeMail,
        )
        is SectionRead.Data -> ReadOnlySavedMailDraft(
            result.value.first,
            (route as? MailEditorRoute.Saved)?.senderLabel.orEmpty(),
            onBack = editors::closeMail,
            attachmentCount = result.value.second,
        )
    }
}

@Composable
internal fun ReadOnlySavedMailDraft(fields: MailComposeFields, senderLabel: String, onBack: () -> Unit, attachmentCount: ULong = 0uL) {
    WorkspaceMailMessage(
        MailMessageContent(
            subject = fields.subject,
            sender = senderLabel,
            sentAt = null,
            plainText = fields.body,
            recipient = fields.toAddresses.takeIf { it.isNotEmpty() }?.joinToString(),
            attachmentCount = attachmentCount,
        ),
        onBack = onBack,
        headerTitle = R.string.mail_delivery_draft,
    )
}

internal enum class DraftAction { Save, Send, CheckSend }

/** Редакция и нативная ссылка не попадают в Bundle. Команда живёт в показе аккаунта. */
internal class MailDraftEditorState(
    val opening: MailEditorOpening,
    val route: MailEditorRoute,
) {
    private val draftId = opening.draftId ?: UUID.randomUUID().toString()
    private var reference by mutableStateOf(opening.reference)
    var sender by mutableStateOf(opening.selected)
    private var savedFields by mutableStateOf(opening.fields?.toEditorText() ?: MailComposeText())
    var fields by mutableStateOf(savedFields)
    var pending by mutableStateOf<DraftAction?>(null)
        private set
    var finishedWithError by mutableStateOf(false)
        private set
    var error by mutableStateOf<Int?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    private var write: Job? = null
    val unsaved: Boolean get() = fields != savedFields
    val canChangeSender: Boolean get() = route is MailEditorRoute.New && reference == null && pending == null

    fun apply(editors: WorkspaceEditingSession, action: DraftAction) {
        if (busy || finishedWithError) return
        busy = true
        error = null
        val edited = fields
        val outgoing = edited.toCoreFields(opening.fields?.replyToId)
        write = editors.scope.launch {
            var step = pending ?: action
            var unclaimedDraft: MailDraftReference? = null
            try {
                val previous = reference
                if (step != DraftAction.CheckSend) {
                    withContext(NonCancellable) {
                        unclaimedDraft = if (previous == null) {
                            editors.profile.createMailDraft(editors.owner, editors.generation, draftId, sender.draftsFolderId, outgoing)
                        } else {
                            editors.profile.updateMailDraft(editors.owner, editors.generation, previous, outgoing)
                        }
                    }
                    ensureActive()
                    reference = unclaimedDraft
                    unclaimedDraft = null
                    savedFields = edited
                    previous?.close()
                }
                if (step == DraftAction.Save) {
                    editors.closeMail()
                } else {
                    val delivery = if (step == DraftAction.CheckSend) {
                        editors.profile.checkGuardedMailSend(editors.owner, editors.generation, sender.mailboxId, draftId)
                    } else {
                        step = DraftAction.CheckSend
                        val retained = checkNotNull(reference)
                        editors.profile.sendMailDraft(editors.owner, editors.generation, retained).row.delivery
                    }
                    ensureActive()
                    when (delivery) {
                        MailDelivery.SENT, MailDelivery.QUEUED -> editors.closeMail()
                        MailDelivery.FAILED -> {
                            finishedWithError = true
                            pending = null
                            error = R.string.mail_delivery_failed
                        }
                        MailDelivery.UNKNOWN, MailDelivery.DRAFT, MailDelivery.RECEIVED -> {
                            pending = DraftAction.CheckSend
                            error = R.string.workspace_write_unknown
                        }
                    }
                }
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (issue is SectionWriteException.UnknownOutcome || pending == DraftAction.CheckSend) {
                    pending = step
                }
                error = issue.messageResource()
            } finally {
                unclaimedDraft?.close()
                busy = false
            }
        }
    }

    fun close() {
        write?.cancel()
        reference?.close()
        reference = null
    }
}

@Composable
private fun EditableMailDraft(model: MailDraftEditorState, editors: WorkspaceEditingSession) {
    val pendingAction = model.pending
    WorkspaceMailCompose(
        value = model.fields,
        senders = model.opening.senders.map { MailSenderOption(it.mailboxId, it.address) },
        selectedSenderId = model.sender.mailboxId,
        canChangeSender = model.canChangeSender,
        busy = model.busy,
        error = model.error?.let { stringResource(it) },
        onValueChange = { model.fields = it },
        onSender = { id -> model.opening.senders.firstOrNull { it.mailboxId == id }?.let { model.sender = it } },
        onSave = if (!model.finishedWithError && (pendingAction == null || pendingAction == DraftAction.Save)) {
            { model.apply(editors, DraftAction.Save) }
        } else null,
        onSend = if (!model.finishedWithError && pendingAction != DraftAction.Save) { { model.apply(editors, DraftAction.Send) } } else null,
        onBack = editors::closeMail,
        locked = model.finishedWithError || pendingAction != null,
        checkingSend = pendingAction == DraftAction.CheckSend,
        confirmLeave = model.unsaved,
        uncertainExit = pendingAction != null,
    )
}

private fun MailComposeFields.toEditorText(): MailComposeText =
    MailComposeText(toAddresses.joinToString(), ccAddresses.joinToString(), bccAddresses.joinToString(), subject, body)

private fun MailComposeText.toCoreFields(replyTo: String?) =
    MailComposeFields(to.splitAddresses(), cc.splitAddresses(), bcc.splitAddresses(), subject, body, replyTo)

private fun String.splitAddresses() = split(',', ';', '\n').map { it.trim() }.filter { it.isNotEmpty() }

internal fun SectionWriteException.toReadProblem(): SectionProblem = when (this) {
    is SectionWriteException.StaleSession -> SectionProblem.Stale
    is SectionWriteException.Denied -> SectionProblem.Denied
    is SectionWriteException.InvalidInput -> SectionProblem.InvalidInput
    is SectionWriteException.NotFound -> SectionProblem.NotFound
    else -> SectionProblem.Unavailable
}

/** Если Core не поддерживает редакцию содержимого, оставляем доступ к обычному чтению. */
internal fun MailEditorRoute.Saved.opensReadOnly(canSend: Boolean, hasReference: Boolean): Boolean =
    readOnly || !canSend || !hasReference
