package com.exordos.workspace.android.mail

import android.content.ContentResolver
import android.net.Uri
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceSectionLoading
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.rememberWorkspaceDocumentPicker
import com.exordos.workspace.android.shell.withStagedWorkspaceDocument
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.MailComposeFields
import uniffi.workspace_android.AttachmentException
import uniffi.workspace_android.AttachmentStagingKind
import uniffi.workspace_android.MailDelivery
import uniffi.workspace_android.MailDraftReference
import uniffi.workspace_android.MailReplyMode
import uniffi.workspace_android.MailSenderEntry
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile
import uniffi.workspace_android.mailDraftHasSendableContent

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
            attachments = (route as? MailEditorRoute.Saved)?.takeIf { result.value.second > 0uL }?.let { saved ->
                {
                    key(profile, owner, generation, saved) {
                        ConnectedMailAttachments(
                            load = { profile.listMailDraftAttachments(owner, generation, saved.mailboxId, saved.folderId, saved.draftId) },
                            createRoute = { profile.mailDraftAttachmentRoute(owner, generation, saved.mailboxId, saved.folderId, saved.draftId) },
                            isCurrent = { editors.active && editors.mailRoute == saved },
                        )
                    }
                }
            },
        )
    }
}

@Composable
internal fun ReadOnlySavedMailDraft(
    fields: MailComposeFields,
    senderLabel: String,
    onBack: () -> Unit,
    attachmentCount: ULong = 0uL,
    attachments: (@Composable () -> Unit)? = null,
) {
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
        attachments = attachments,
    )
}

internal enum class DraftAction { Save, Send, CheckSend }

/** Редакция и нативная ссылка не попадают в Bundle. Команда живёт в показе аккаунта. */
internal class MailDraftEditorState(
    val opening: MailEditorOpening,
    val route: MailEditorRoute,
) {
    val draftId = opening.draftId ?: UUID.randomUUID().toString()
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
    var attachmentRevision by mutableIntStateOf(0)
        private set
    var attachmentRecoveryRequired by mutableStateOf(false)
        private set
    var selectingAttachment by mutableStateOf(false)
    var changingAttachments by mutableStateOf(false)
        private set
    private var attachmentWriteStarted = false
    private var write: Job? = null
    val unsaved: Boolean get() = fields != savedFields
    val canChangeSender: Boolean get() = route is MailEditorRoute.New && reference == null && pending == null
    val hasSavedDraft: Boolean get() = reference != null
    val canChangeAttachments: Boolean get() = !busy && !finishedWithError && pending == null && !attachmentRecoveryRequired

    fun apply(editors: WorkspaceEditingSession, action: DraftAction) {
        if (busy || finishedWithError || attachmentRecoveryRequired) return
        val edited = fields
        val outgoing = edited.toCoreFields(opening.fields?.replyToId)
        if (pending == null && action == DraftAction.Send && !mailDraftHasSendableContent(edited.recipientAddresses(), edited.body)) {
            error = R.string.mail_compose_send_requirements
            return
        }
        busy = true
        error = null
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

    /** Создаёт обычный черновик при необходимости и присоединяет выбранный через SAF файл. */
    fun addAttachment(editors: WorkspaceEditingSession, resolver: ContentResolver, uri: Uri) {
        changeAttachments(editors) {
            withStagedWorkspaceDocument(resolver, uri, create = { document ->
                editors.profile.createAttachmentStaging(editors.owner, editors.generation,
                    document.name, document.mimeType, AttachmentStagingKind.MAIL)
            }) { staged ->
                val previous = reference ?: persistAttachmentDraft(editors)
                coroutineScope {
                    // При уходе остановка staging прерывает обработку Core, даже если итоговый handle ещё поднимается.
                    val cancellation = launch(start = CoroutineStart.UNDISPATCHED) {
                        try { awaitCancellation() } finally { withContext(NonCancellable + Dispatchers.IO) { staged.stop() } }
                    }
                    try {
                        attachmentWriteStarted = true
                        replaceAttachmentReference(previous) {
                            editors.profile.addMailDraftAttachment(editors.owner, editors.generation, previous, staged)
                        }
                    } finally {
                        cancellation.cancel()
                    }
                }
            }
        }
    }

    /** Удаляет только ссылку из текущей редакции. Core повторно проверяет снимок. */
    fun removeAttachment(editors: WorkspaceEditingSession, id: String) {
        changeAttachments(editors) {
            val previous = reference ?: return@changeAttachments
            attachmentWriteStarted = true
            replaceAttachmentReference(previous) {
                editors.profile.removeMailDraftAttachment(editors.owner, editors.generation, previous, id)
            }
        }
    }

    private suspend fun persistAttachmentDraft(editors: WorkspaceEditingSession): MailDraftReference {
        val edited = fields
        attachmentWriteStarted = true
        replaceAttachmentReference(null) {
            editors.profile.createMailDraft(editors.owner, editors.generation, draftId, sender.draftsFolderId,
                edited.toCoreFields(opening.fields?.replyToId))
        }
        attachmentWriteStarted = false
        savedFields = edited
        return checkNotNull(reference)
    }

    private suspend fun replaceAttachmentReference(previous: MailDraftReference?, acquire: suspend () -> MailDraftReference) {
        var unclaimed: MailDraftReference? = null
        try {
            withContext(NonCancellable) { unclaimed = acquire() }
            kotlinx.coroutines.currentCoroutineContext().ensureActive()
            reference = unclaimed
            unclaimed = null
            previous?.close()
            attachmentRevision++
        } finally {
            unclaimed?.close()
        }
    }

    private fun changeAttachments(editors: WorkspaceEditingSession, operation: suspend () -> Unit) {
        if (!canChangeAttachments) return
        busy = true
        changingAttachments = true
        attachmentWriteStarted = false
        error = null
        write = editors.scope.launch {
            try {
                operation()
            } catch (issue: AttachmentException) {
                ensureActive()
                attachmentRecoveryRequired = issue is AttachmentException.UnknownOutcome || issue is AttachmentException.Conflict
                if (attachmentRecoveryRequired) attachmentRevision++
                error = when {
                    attachmentRecoveryRequired -> R.string.mail_attachment_reopen
                    issue is AttachmentException.TooLarge -> R.string.mail_attachment_too_large
                    else -> R.string.mail_attachment_change_failed
                }
            } catch (issue: SectionWriteException) {
                ensureActive()
                attachmentRecoveryRequired = issue is SectionWriteException.UnknownOutcome || issue is SectionWriteException.Conflict
                error = if (attachmentRecoveryRequired) R.string.mail_attachment_reopen else issue.messageResource()
            } catch (_: IOException) {
                ensureActive()
                error = R.string.mail_attachment_change_failed
            } catch (_: SecurityException) {
                ensureActive()
                error = R.string.mail_attachment_change_failed
            } finally {
                changingAttachments = false
                attachmentWriteStarted = false
                busy = false
            }
        }
    }

    fun selectAttachment(pick: () -> Boolean) {
        if (!canChangeAttachments || selectingAttachment) return
        selectingAttachment = true
        if (!pick()) {
            selectingAttachment = false
            error = R.string.mail_attachment_picker_unavailable
        }
    }

    fun cancelAttachmentChange() {
        if (!changingAttachments) return
        if (attachmentWriteStarted) {
            attachmentRecoveryRequired = true
            attachmentRevision++
            error = R.string.mail_attachment_reopen
        }
        write?.cancel()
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
    val resolver = LocalContext.current.contentResolver
    fun acceptAttachment(uri: Uri?) {
        val requested = model.selectingAttachment
        model.selectingAttachment = false
        if (uri != null && requested && editors.active && editors.mailDraft === model) {
            model.addAttachment(editors, resolver, uri)
        }
    }
    val pick = rememberWorkspaceDocumentPicker(onPicked = ::acceptAttachment)
    val pickImage = rememberWorkspaceDocumentPicker(mimeTypes = arrayOf("image/*"), onPicked = ::acceptAttachment)
    WorkspaceMailCompose(
        value = model.fields,
        senders = model.opening.senders.map { MailSenderOption(it.mailboxId, it.address) },
        selectedSenderId = model.sender.mailboxId,
        canChangeSender = model.canChangeSender,
        busy = model.busy,
        error = model.error?.let { stringResource(it) },
        onValueChange = { model.fields = it },
        onSender = { id -> model.opening.senders.firstOrNull { it.mailboxId == id }?.let { model.sender = it } },
        onSave = if (!model.finishedWithError && !model.attachmentRecoveryRequired &&
            (pendingAction == null || pendingAction == DraftAction.Save)) {
            { model.apply(editors, DraftAction.Save) }
        } else null,
        onSend = if (!model.finishedWithError && !model.attachmentRecoveryRequired && pendingAction != DraftAction.Save) {
            { model.apply(editors, DraftAction.Send) }
        } else null,
        onBack = editors::closeMail,
        locked = model.finishedWithError || model.attachmentRecoveryRequired || pendingAction != null,
        checkingSend = pendingAction == DraftAction.CheckSend,
        confirmLeave = model.unsaved,
        uncertainExit = model.attachmentRecoveryRequired || pendingAction != null,
        onAttach = { model.selectAttachment(pick) },
        onAttachImage = { model.selectAttachment(pickImage) },
        canAttach = model.canChangeAttachments && !model.selectingAttachment,
        hasSavedDraft = model.hasSavedDraft,
        retryingSave = pendingAction == DraftAction.Save,
        resumingSend = pendingAction == DraftAction.Send,
        title = when (val route = model.route) {
            MailEditorRoute.New -> R.string.mail_compose_title_new
            is MailEditorRoute.Saved -> R.string.mail_delivery_draft
            is MailEditorRoute.Reply -> when (route.mode) {
                MailReplyMode.REPLY -> R.string.mail_reply
                MailReplyMode.REPLY_ALL -> R.string.mail_reply_all
                MailReplyMode.FORWARD -> R.string.mail_forward
            }
        },
        attachments = {
            if (model.changingAttachments) {
                TextButton(onClick = model::cancelAttachmentChange, modifier = Modifier.testTag("mailCancelAttachment")) {
                    Text(stringResource(R.string.mail_attachment_cancel))
                }
            }
            if (model.hasSavedDraft) {
                val sender = model.sender
                ConnectedMailAttachments(
                    load = { editors.profile.listMailDraftAttachments(editors.owner, editors.generation,
                        sender.mailboxId, sender.draftsFolderId, model.draftId) },
                    createRoute = { editors.profile.mailDraftAttachmentRoute(editors.owner, editors.generation,
                        sender.mailboxId, sender.draftsFolderId, model.draftId) },
                    isCurrent = { editors.active && editors.mailDraft === model },
                    revision = model.attachmentRevision,
                    disabled = model.busy || model.selectingAttachment,
                    compact = true,
                    onRemove = if (model.canChangeAttachments) ({ model.removeAttachment(editors, it.id) }) else null,
                )
            }
        },
    )
}

private fun MailComposeFields.toEditorText(): MailComposeText =
    MailComposeText(MailRecipientInput(toAddresses), MailRecipientInput(ccAddresses), MailRecipientInput(bccAddresses), subject, body)

private fun MailComposeText.toCoreFields(replyTo: String?) =
    MailComposeFields(to.addressesForWrite(), cc.addressesForWrite(), bcc.addressesForWrite(), subject, body, replyTo)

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
