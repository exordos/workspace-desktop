package com.exordos.workspace.android.mail

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceSectionLoading
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.readWorkspaceSection
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.DateTimeParseException
import java.util.Locale
import kotlinx.coroutines.launch
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import uniffi.workspace_android.MailFolderEntry
import uniffi.workspace_android.MailDelivery
import uniffi.workspace_android.MailMessageEntry
import uniffi.workspace_android.MailPageCursor
import uniffi.workspace_android.MailReplyMode
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile

/** Читает только ящики активного входа. Выбранные папка и письмо принадлежат его показу. */
@Composable
internal fun ConnectedWorkspaceMail(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    editors: WorkspaceEditingSession,
) {
    var foldersRead by remember { mutableStateOf<SectionRead<List<MailFolderEntry>>>(SectionRead.Loading) }
    var folderReadAttempt by remember { mutableIntStateOf(0) }
    var folderId by rememberSaveable { mutableStateOf<String?>(null) }
    var openedMessage by rememberSaveable { mutableStateOf<String?>(null) }
    var foldersVisible by rememberSaveable { mutableStateOf(false) }
    var recovery by rememberSaveable { mutableStateOf<String?>(null) }
    LaunchedEffect(profile, owner, generation, folderReadAttempt) {
        foldersRead = readWorkspaceSection { profile.loadMailFolders(owner, generation) }
        val result = foldersRead
        if (result is SectionRead.Data && result.value.none { it.id == folderId }) {
            folderId = result.value.firstOrNull { it.inbox }?.id ?: result.value.firstOrNull()?.id
            openedMessage = null
        }
    }

    val editing = editors.mailRoute
    if (editing != null) {
        ConnectedMailCompose(profile, owner, generation, editing, editors)
        return
    }

    val recoveryRoute = recovery?.let { MailRecoveryRoute.valueOf(it) }
    if (recoveryRoute != null) {
        ConnectedMailRecovery(
            profile, owner, generation, recoveryRoute,
            onOpenDraft = { row, label ->
                editors.openMail(MailEditorRoute.Saved(row.mailboxId, row.folderId, row.id, label, readOnly = !row.editable))
            },
            onBack = { recovery = null },
        )
        return
    }

    when (val folders = foldersRead) {
        SectionRead.Loading -> WorkspaceSectionLoading()
        is SectionRead.Failed -> WorkspaceSectionProblem(
            R.string.workspace_section_mail,
            folders.problem,
            onRetry = { folderReadAttempt++ },
        )
        is SectionRead.Data -> {
            val activeFolder = folderId
            val messageId = openedMessage
            when {
                foldersVisible -> WorkspaceMailFolders(
                    folders.value.map { MailFolder(it.mailboxId, it.id, it.title) },
                    onFolder = {
                        folderId = it.id
                        openedMessage = null
                        foldersVisible = false
                    },
                    onBack = { foldersVisible = false },
                    onDrafts = { recovery = MailRecoveryRoute.Drafts.name },
                    onPending = { recovery = MailRecoveryRoute.Pending.name },
                )
                activeFolder != null && messageId != null -> ConnectedMailMessage(
                    profile, owner, generation, activeFolder, messageId,
                    isCurrent = { editors.active && editors.mailRoute == null && folderId == activeFolder && openedMessage == messageId },
                    onBack = { openedMessage = null },
                    onReply = { mailbox, mode -> editors.openMail(MailEditorRoute.Reply(activeFolder, messageId, mailbox, mode)) },
                )
                activeFolder != null -> key(activeFolder) {
                    ConnectedMailFolder(
                        profile, owner, generation, activeFolder,
                        onOpenFolders = { foldersVisible = true },
                        onOpen = { row ->
                            val mailbox = row.mailboxId
                            if (row.delivery == MailDelivery.DRAFT) {
                                editors.openMail(MailEditorRoute.Saved(mailbox, row.folderId, row.id, row.sender, readOnly = mailbox == null))
                            } else {
                                openedMessage = row.id
                            }
                        },
                        onCompose = { editors.openMail(MailEditorRoute.New) },
                    )
                }
                else -> WorkspaceMailInbox(
                    MailInboxState.Ready(emptyList()), "", false, emptySet(),
                    onQueryChanged = null,
                    onUnreadOnlyChanged = {},
                    onOpenFolders = { foldersVisible = true },
                    onCompose = { editors.openMail(MailEditorRoute.New) },
                    onOpenMessage = {},
                    onToggleSelected = null,
                    onRetry = { folderReadAttempt++ },
                )
            }
        }
    }
}

@Composable
private fun ConnectedMailFolder(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    folderId: String,
    onOpenFolders: () -> Unit,
    onOpen: (MailMessageEntry) -> Unit,
    onCompose: () -> Unit,
) {
    var read by remember { mutableStateOf<SectionRead<List<MailMessageEntry>>>(SectionRead.Loading) }
    var cursor by remember { mutableStateOf<MailPageCursor?>(null) }
    var nextFailed by remember { mutableStateOf(false) }
    var nextLoading by remember { mutableStateOf(false) }
    var firstLoadAttempt by remember { mutableIntStateOf(0) }
    var query by rememberSaveable { mutableStateOf("") }
    var unreadOnly by rememberSaveable { mutableStateOf(false) }
    val locale = LocalConfiguration.current.locales[0]
    val scope = rememberCoroutineScope()
    DisposableEffect(Unit) {
        onDispose { cursor?.close() }
    }

    suspend fun loadPage(previous: MailPageCursor?) {
        var unclaimedCursor: MailPageCursor? = null
        try {
            when (val result = readWorkspaceSection {
                withContext(NonCancellable) {
                    profile.loadMailFolder(owner, generation, folderId, previous).also {
                        unclaimedCursor = it.next
                    }
                }
            }) {
                SectionRead.Loading -> Unit
                is SectionRead.Failed -> {
                    if (previous != null && result.problem == SectionProblem.Unavailable) nextFailed = true
                    else read = result
                }
                is SectionRead.Data -> {
                    val retained = if (previous == null) emptyList()
                    else (read as? SectionRead.Data)?.value.orEmpty()
                    read = SectionRead.Data((retained + result.value.rows).distinctBy { it.id })
                    cursor?.close()
                    cursor = unclaimedCursor
                    unclaimedCursor = null
                }
            }
        } finally {
            unclaimedCursor?.close()
        }
    }

    LaunchedEffect(profile, owner, generation, folderId, firstLoadAttempt) {
        read = SectionRead.Loading
        loadPage(null)
    }

    val state = when (val result = read) {
        SectionRead.Loading -> MailInboxState.Loading
        is SectionRead.Failed -> {
            WorkspaceSectionProblem(
                R.string.workspace_section_mail,
                result.problem,
                onRetry = { firstLoadAttempt++ },
                onBack = onOpenFolders,
            )
            return
        }
        is SectionRead.Data -> {
            val search = query.trim()
            val rows = result.value.filter { message ->
                (!unreadOnly || message.unread) && (search.isEmpty() ||
                    message.sender.contains(search, ignoreCase = true) ||
                    message.subject.contains(search, ignoreCase = true) ||
                    message.preview.contains(search, ignoreCase = true))
            }
            MailInboxState.Ready(
                rows.groupBy { formatMailTime(it.sentAt ?: it.createdAt, locale, dateOnly = true).orEmpty() }
                    .map { (date, messages) -> MailMessageGroup(date, date, messages.map { it.toUiRow(locale) }) },
            )
        }
    }
    WorkspaceMailInbox(
        state = state,
        query = query,
        unreadOnly = unreadOnly,
        selectedMessageIds = emptySet(),
        onQueryChanged = { query = it },
        onUnreadOnlyChanged = { unreadOnly = it },
        onOpenFolders = onOpenFolders,
        onCompose = onCompose,
        onOpenMessage = { id -> (read as? SectionRead.Data)?.value?.firstOrNull { it.id == id }?.let(onOpen) },
        onToggleSelected = null,
        onRetry = { firstLoadAttempt++ },
        nextPageLoading = nextLoading,
        nextPageFailed = nextFailed,
        onNextPage = cursor?.let { page ->
            {
                if (!nextLoading) {
                    nextLoading = true
                    nextFailed = false
                    scope.launch {
                        try {
                            loadPage(page)
                        } finally {
                            nextLoading = false
                        }
                    }
                }
            }
        },
    )
}

@Composable
private fun ConnectedMailMessage(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    folderId: String,
    messageId: String,
    isCurrent: () -> Boolean,
    onBack: () -> Unit,
    onReply: (String?, MailReplyMode) -> Unit = { _, _ -> },
) {
    var attempt by remember { mutableIntStateOf(0) }
    val locale = LocalConfiguration.current.locales[0]
    val request = androidx.compose.runtime.produceState<SectionRead<uniffi.workspace_android.MailMessageContent>>(
        SectionRead.Loading,
        folderId,
        messageId,
        attempt,
    ) {
        value = SectionRead.Loading
        value = readWorkspaceSection { profile.loadMailMessage(owner, generation, folderId, messageId) }
    }
    when (val result = request.value) {
        SectionRead.Loading -> WorkspaceSectionLoading(onBack)
        is SectionRead.Failed -> WorkspaceSectionProblem(
            R.string.workspace_section_mail, result.problem, onRetry = { attempt++ }, onBack = onBack,
        )
        is SectionRead.Data -> {
            val row = result.value.row
            val canMutate = row.delivery != MailDelivery.DRAFT
            LaunchedEffect(row.id, row.unread, canMutate) {
                if (row.unread && canMutate) {
                    try {
                        profile.markMailRead(owner, generation, folderId, row.id)
                    } catch (_: SectionWriteException) {
                        // Карточка уже открылась. При возврате список прочитает подтверждённый флаг.
                    }
                }
            }
            WorkspaceMailMessage(
                MailMessageContent(
                    subject = row.subject,
                    sender = row.sender,
                    sentAt = formatMailTime(row.sentAt ?: row.createdAt, locale, dateOnly = true),
                    plainText = result.value.body,
                    recipient = result.value.toAddresses.takeIf { it.isNotEmpty() }?.joinToString(),
                    delivery = row.delivery.toUi(),
                ),
                onBack = onBack,
                onReply = row.mailboxId?.takeIf { canMutate }?.let { mailbox -> { onReply(mailbox, MailReplyMode.REPLY) } },
                onReplyAll = row.mailboxId?.takeIf { canMutate }?.let { mailbox -> { onReply(mailbox, MailReplyMode.REPLY_ALL) } },
                onForward = if (canMutate) ({ onReply(row.mailboxId, MailReplyMode.FORWARD) }) else null,
                attachments = if (row.attachmentCount == 0uL) null else {
                    {
                        key(profile, owner, generation, folderId, row.id) {
                            ConnectedMailAttachments(
                                load = { profile.listMailMessageAttachments(owner, generation, folderId, row.id) },
                                createRoute = { profile.mailMessageAttachmentRoute(owner, generation, folderId, row.id) },
                                isCurrent = isCurrent,
                            )
                        }
                    }
                },
            )
        }
    }
}

private fun MailMessageEntry.toUiRow(locale: Locale) = MailMessageRow(
    id = id,
    sender = sender,
    subject = subject,
    preview = preview,
    time = formatMailTime(sentAt ?: createdAt, locale),
    unread = unread,
    starred = starred,
    attachmentCount = attachmentCount.coerceAtMost(Int.MAX_VALUE.toULong()).toInt(),
    delivery = delivery.toUi(),
)

internal fun MailDelivery.toUi(): MailDeliveryBadge? = when (this) {
    MailDelivery.DRAFT -> MailDeliveryBadge.Draft
    MailDelivery.QUEUED -> MailDeliveryBadge.Queued
    MailDelivery.SENT -> MailDeliveryBadge.Sent
    MailDelivery.FAILED -> MailDeliveryBadge.Failed
    MailDelivery.UNKNOWN -> MailDeliveryBadge.Unknown
    MailDelivery.RECEIVED -> null
}

private fun formatMailTime(value: String, locale: Locale, dateOnly: Boolean = false): String? =
    try {
        val formatter = if (dateOnly) DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM)
        else DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)
        formatter.withLocale(locale).withZone(ZoneId.systemDefault()).format(Instant.parse(value))
    } catch (_: DateTimeParseException) {
        null
    }
