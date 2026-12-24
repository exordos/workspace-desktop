package com.exordos.workspace.android.mail

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceSectionLoading
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.readWorkspaceSection
import com.exordos.workspace.android.shell.toProblem
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.MailDraftMailboxEntry
import uniffi.workspace_android.MailOutgoingMailboxEntry
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.PendingMailSend
import uniffi.workspace_android.SavedMailDraftCursor
import uniffi.workspace_android.SavedMailDraftRow
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.WorkspaceProfile

internal enum class MailRecoveryRoute { Drafts, Pending, Outgoing }

/** После возврата или перезапуска находит серверные черновики и проверяет неизвестную отправку. */
@Composable
internal fun ConnectedMailRecovery(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    route: MailRecoveryRoute,
    onOpenDraft: (SavedMailDraftRow, String?) -> Unit,
    onBack: () -> Unit,
) {
    // Список незавершённых отправок берём из локального Core даже без запроса ящиков по сети.
    if (route == MailRecoveryRoute.Pending) {
        MailPendingSends(profile, owner, generation, onBack)
        return
    }

    if (route == MailRecoveryRoute.Outgoing) {
        ConnectedMailOutgoing(profile, owner, generation, onBack)
        return
    }
    var attempt by remember { mutableIntStateOf(0) }
    val mailboxes by produceState<SectionRead<List<MailDraftMailboxEntry>>>(SectionRead.Loading, attempt) {
        value = SectionRead.Loading
        try {
            val result = profile.loadMailDraftMailboxes(owner, generation)
            ensureActive()
            value = SectionRead.Data(result)
        } catch (issue: SectionReadException) {
            ensureActive()
            value = SectionRead.Failed(issue.toProblem())
        }
    }

    when (val input = mailboxes) {
        SectionRead.Loading -> WorkspaceSectionLoading(onBack)
        is SectionRead.Failed -> WorkspaceSectionProblem(
            R.string.mail_saved_drafts, input.problem, onRetry = { attempt++ }, onBack = onBack,
        )
        is SectionRead.Data -> MailSavedDrafts(profile, owner, generation, input.value, onOpenDraft, onBack)
    }
}

@Composable
private fun ConnectedMailOutgoing(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    onBack: () -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    val mailboxes by produceState<SectionRead<List<MailOutgoingMailboxEntry>>>(SectionRead.Loading, attempt) {
        value = SectionRead.Loading
        value = readWorkspaceSection {
            profile.loadMailOutgoingMailboxes(owner, generation)
        }
    }
    when (val input = mailboxes) {
        SectionRead.Loading -> WorkspaceSectionLoading(onBack)
        is SectionRead.Failed -> WorkspaceSectionProblem(
            R.string.mail_outgoing, input.problem, onRetry = { attempt++ }, onBack = onBack,
        )
        is SectionRead.Data -> MailOutgoing(profile, owner, generation, input.value, onBack)
    }
}

@Composable
private fun MailOutgoing(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    mailboxes: List<MailOutgoingMailboxEntry>,
    onBack: () -> Unit,
) {
    var selected by rememberSaveable { mutableStateOf<String?>(null) }
    val mailbox = mailboxes.firstOrNull { it.mailboxId == selected } ?: mailboxes.firstOrNull()
    if (mailbox == null) {
        RecoveryScaffold(R.string.mail_outgoing, onBack) {
            Text(stringResource(R.string.mail_outgoing_no_mailboxes), color = WorkspaceSecondary)
        }
        return
    }

    BackHandler(onBack = onBack)
    key(mailbox.mailboxId) {
        ConnectedMailFolder(
            profile, owner, generation, mailbox.mailboxId,
            onOpenFolders = onBack,
            onOpen = null,
            onCompose = null,
            title = R.string.mail_outgoing,
            emptyLabel = R.string.mail_outgoing_empty,
            navigationLabel = R.string.mail_back,
            showUnreadFilter = false,
            headerContent = {
                OutgoingMailboxChooser(mailboxes, mailbox) { selected = it }
            },
            load = { profile.loadMailOutgoing(owner, generation, mailbox.mailboxId, it) },
        )
    }
}

@Composable
internal fun OutgoingMailboxChooser(
    mailboxes: List<MailOutgoingMailboxEntry>,
    selected: MailOutgoingMailboxEntry,
    onSelect: (String) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    val current = selected.address ?: stringResource(
        R.string.mail_outgoing_mailbox_number, mailboxes.indexOf(selected) + 1,
    )
    Box(Modifier.fillMaxWidth().padding(horizontal = 12.dp)) {
        if (mailboxes.size == 1) {
            Text(current, color = WorkspaceSecondary, style = WorkspaceBody)
        } else {
            TextButton(onClick = { expanded = true }, modifier = Modifier.testTag("mailOutgoingMailbox")) {
                Text(current)
            }
            DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                mailboxes.forEachIndexed { index, mailbox ->
                    DropdownMenuItem(
                        text = { Text(mailbox.address ?: stringResource(R.string.mail_outgoing_mailbox_number, index + 1)) },
                        enabled = mailbox.mailboxId != selected.mailboxId,
                        onClick = { expanded = false; onSelect(mailbox.mailboxId) },
                        modifier = Modifier.testTag("mailOutgoingMailbox-${mailbox.mailboxId}"),
                    )
                }
            }
        }
    }
}

@Composable
private fun MailSavedDrafts(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    mailboxes: List<MailDraftMailboxEntry>,
    onOpenDraft: (SavedMailDraftRow, String?) -> Unit,
    onBack: () -> Unit,
) {
    var selectedMailbox by rememberSaveable { mutableStateOf<String?>(null) }
    val mailboxId = selectedMailbox?.takeIf { id -> mailboxes.any { it.mailboxId == id } }
        ?: mailboxes.firstOrNull()?.mailboxId
    val currentMailbox by rememberUpdatedState(mailboxId)
    var cursor by remember { mutableStateOf<SavedMailDraftCursor?>(null) }
    var rows by remember { mutableStateOf(emptyList<SavedMailDraftRow>()) }
    var loading by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<Int?>(null) }
    val scope = rememberCoroutineScope()
    var operation by remember { mutableStateOf<kotlinx.coroutines.Job?>(null) }
    DisposableEffect(Unit) { onDispose { cursor?.close() } }

    suspend fun load(mailbox: String, previous: SavedMailDraftCursor?) {
        var acquired: SavedMailDraftCursor? = null
        try {
            val page = withContext(NonCancellable) {
                profile.listSavedMailDrafts(owner, generation, mailbox, previous).also { acquired = it.next }
            }
            kotlinx.coroutines.currentCoroutineContext().ensureActive()
            if (currentMailbox != mailbox) return
            rows = if (previous == null) page.rows else (rows + page.rows).distinctBy { it.id }
            cursor?.close()
            cursor = acquired
            acquired = null
        } catch (issue: SectionWriteException) {
            kotlinx.coroutines.currentCoroutineContext().ensureActive()
            if (currentMailbox == mailbox) error = issue.messageResource()
        } finally {
            acquired?.close()
            if (currentMailbox == mailbox) loading = false
        }
    }

    LaunchedEffect(mailboxId) {
        operation?.cancel()
        rows = emptyList()
        error = null
        cursor?.close()
        cursor = null
        mailboxId?.let {
            loading = true
            load(it, null)
        }
    }
    RecoveryScaffold(R.string.mail_saved_drafts, onBack) {
        if (mailboxes.size > 1) {
            for (mailbox in mailboxes) {
                TextButton(onClick = { selectedMailbox = mailbox.mailboxId }, enabled = mailbox.mailboxId != mailboxId) {
                    Text(mailbox.address ?: mailbox.title)
                }
            }
        }
        error?.let { Text(stringResource(it), color = WorkspaceSecondary) }
        if (!loading && rows.isEmpty() && error == null) {
            Text(stringResource(R.string.mail_empty), color = WorkspaceSecondary, style = WorkspaceBody)
        }
        LazyColumn(Modifier.fillMaxWidth()) {
            items(rows, key = { it.id }) { row ->
                TextButton(
                    onClick = {
                        val mailbox = mailboxes.firstOrNull { it.mailboxId == row.mailboxId }
                        onOpenDraft(row, mailbox?.address ?: mailbox?.title)
                    },
                    modifier = Modifier.fillMaxWidth().testTag("mailSavedDraft-${row.id}"),
                ) {
                    Text(row.subject.ifBlank { stringResource(R.string.mail_no_subject) }, style = WorkspaceBody)
                }
            }
        }
        if (loading) CircularProgressIndicator()
        val mailbox = mailboxId
        if (!loading && mailbox != null && (cursor != null || error != null)) {
            TextButton(onClick = {
                if (!loading) {
                    loading = true
                    error = null
                    operation = scope.launch { load(mailbox, cursor) }
                }
            }) {
                Text(stringResource(if (error != null) R.string.mail_retry else R.string.mail_load_more))
            }
        }
    }
}

@Composable
private fun MailPendingSends(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    onBack: () -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    val statuses = remember { mutableStateMapOf<String, Int>() }
    val checking = remember { mutableStateMapOf<String, Boolean>() }
    val scope = rememberCoroutineScope()
    val pending by produceState<SectionRead<List<PendingMailSend>>>(SectionRead.Loading, attempt) {
        value = SectionRead.Loading
        try {
            val result = profile.listPendingMailSends(owner, generation)
            ensureActive()
            value = SectionRead.Data(result)
        } catch (issue: SectionWriteException) {
            ensureActive()
            value = SectionRead.Failed(issue.toReadProblem())
        }
    }
    when (val result = pending) {
        SectionRead.Loading -> WorkspaceSectionLoading(onBack)
        is SectionRead.Failed -> WorkspaceSectionProblem(
            R.string.mail_pending_sends, result.problem, onRetry = { attempt++ }, onBack = onBack,
        )
        is SectionRead.Data -> RecoveryScaffold(R.string.mail_pending_sends, onBack) {
            if (result.value.isEmpty()) Text(stringResource(R.string.mail_pending_empty), color = WorkspaceSecondary)
            LazyColumn {
                items(result.value, key = { it.draftId }) { row ->
                    Text(
                        stringResource(R.string.mail_pending_item, row.draftId.takeLast(8)),
                        color = WorkspaceText,
                        style = WorkspaceBody,
                    )
                    val info = statuses[row.draftId]
                    if (info != null) Text(stringResource(info), color = WorkspaceSecondary, style = WorkspaceCaption)
                    val resolved = info == R.string.mail_delivery_queued || info == R.string.mail_delivery_sent ||
                        info == R.string.mail_delivery_failed
                    TextButton(
                        enabled = checking[row.draftId] != true && !resolved,
                        modifier = Modifier.testTag("mailCheckPending-${row.draftId}"),
                        onClick = {
                            if (checking[row.draftId] != true) {
                                checking[row.draftId] = true
                                scope.launch {
                                    try {
                                        val delivery = profile.checkGuardedMailSend(owner, generation, row.mailboxId, row.draftId)
                                        ensureActive()
                                        statuses[row.draftId] = delivery.toUi()?.label ?: R.string.mail_delivery_unknown
                                    } catch (issue: SectionWriteException) {
                                        ensureActive()
                                        statuses[row.draftId] = issue.messageResource()
                                    } finally {
                                        checking.remove(row.draftId)
                                    }
                                }
                            }
                        },
                    ) { Text(stringResource(R.string.mail_delivery_check)) }
                }
            }
        }
    }
}

@Composable
private fun RecoveryScaffold(title: Int, onBack: () -> Unit, content: @Composable () -> Unit) {
    BackHandler(onBack = onBack)
    Column(Modifier.fillMaxSize()) {
        WorkspaceSectionHeader(
            stringResource(title),
            leading = { TextButton(onClick = onBack) { Text(stringResource(R.string.mail_back)) } },
        )
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 12.dp),
            horizontalAlignment = Alignment.Start,
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) { content() }
    }
}
