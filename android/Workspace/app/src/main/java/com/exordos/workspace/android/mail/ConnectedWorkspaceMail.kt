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
import androidx.annotation.StringRes
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceSectionLoading
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.readWorkspaceSection
import com.exordos.workspace.android.shell.messageResource
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.format.DateTimeParseException
import java.util.Locale
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import uniffi.workspace_android.MailFolderEntry
import uniffi.workspace_android.MailFolderKind
import uniffi.workspace_android.MailFolderPage
import uniffi.workspace_android.MailMessageAction
import uniffi.workspace_android.MailDelivery
import uniffi.workspace_android.MailMessageEntry
import uniffi.workspace_android.MailPageCursor
import uniffi.workspace_android.MailReplyMode
import uniffi.workspace_android.MailMailboxEntry
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile

/** Хранит подтверждённый каталог, пока временный сбой не сменится ответом сервера. */
internal data class WorkspaceMailboxCatalog(
    val rows: List<MailMailboxEntry> = emptyList(),
    val refreshFailed: Boolean = false,
) {
    fun include(confirmed: MailMailboxEntry) =
        copy(rows = (listOf(confirmed) + rows).distinctBy { it.mailboxId })

    fun apply(result: SectionRead<List<MailMailboxEntry>>): WorkspaceMailboxCatalog = when (result) {
        is SectionRead.Data -> WorkspaceMailboxCatalog(result.value)
        is SectionRead.Failed -> WorkspaceMailboxCatalog(
            rows = if (result.problem == SectionProblem.Unavailable) rows else emptyList(),
            refreshFailed = true,
        )
        SectionRead.Loading -> this
    }
}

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
    var folderNotice by remember { mutableStateOf<Int?>(null) }
    var createFolderVisible by rememberSaveable { mutableStateOf(false) }
    var mailboxConnectionVisible by remember { mutableStateOf(false) }
    var mailboxCatalog by remember { mutableStateOf(WorkspaceMailboxCatalog()) }
    var folderRefreshFailed by remember { mutableStateOf(false) }
    val creation = editors.mailFolderCreation
    val connection = editors.mailboxConnection
    val confirmedMailbox = connection.result
    LaunchedEffect(confirmedMailbox) {
        if (confirmedMailbox != null && editors.active) {
            mailboxCatalog = mailboxCatalog.include(confirmedMailbox)
            mailboxConnectionVisible = false
            connection.consumeResult()
            folderReadAttempt++
        }
    }
    LaunchedEffect(editors, foldersVisible, folderReadAttempt) {
        if (!foldersVisible || !editors.active) return@LaunchedEffect
        val result = readWorkspaceSection { profile.loadMailMailboxes(owner, generation) }
        if (editors.active) mailboxCatalog = mailboxCatalog.apply(result)
    }
    val newFolder = creation.result
    LaunchedEffect(newFolder) {
        if (newFolder != null && editors.active) {
            val folders = (foldersRead as? SectionRead.Data)?.value.orEmpty()
            foldersRead = SectionRead.Data((folders + newFolder).distinctBy { it.id })
            if (createFolderVisible && foldersVisible) {
                folderId = newFolder.id
                openedMessage = null
                foldersVisible = false
                createFolderVisible = false
            }
            creation.consumeResult()
            folderReadAttempt++
        }
    }
    LaunchedEffect(profile, owner, generation, folderReadAttempt) {
        val result = readWorkspaceSection { profile.loadMailFolders(owner, generation) }
        folderRefreshFailed = result is SectionRead.Failed && result.problem == SectionProblem.Unavailable &&
            foldersRead is SectionRead.Data
        if (folderRefreshFailed) return@LaunchedEffect
        foldersRead = result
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
            val activeFolder = folders.value.firstOrNull { it.id == folderId }
            val messageId = openedMessage
            when {
                foldersVisible -> WorkspaceMailFolders(
                    folders.value.map { MailFolder(it.mailboxId, it.id, it.title) },
                    onFolder = {
                        folderId = it.id
                        openedMessage = null
                        folderNotice = null
                        foldersVisible = false
                    },
                    onBack = { foldersVisible = false },
                    onDrafts = { recovery = MailRecoveryRoute.Drafts.name },
                    onPending = { recovery = MailRecoveryRoute.Pending.name },
                    onOutgoing = { recovery = MailRecoveryRoute.Outgoing.name },
                    onCreateFolder = { createFolderVisible = true },
                    mailboxes = mailboxCatalog.rows,
                    onConnectMailbox = { mailboxConnectionVisible = true },
                    checkingMailboxConnection = connection.pending != null,
                    onRefresh = { folderReadAttempt++ },
                    refreshFailed = mailboxCatalog.refreshFailed || folderRefreshFailed,
                )
                activeFolder != null && messageId != null -> ConnectedMailMessage(
                    profile, owner, generation, activeFolder, messageId,
                    isCurrent = { editors.active && editors.mailRoute == null && folderId == activeFolder.id && openedMessage == messageId },
                    onBack = { openedMessage = null },
                    onFolderChanged = { notice -> folderNotice = notice; openedMessage = null },
                    onReply = { mailbox, mode -> editors.openMail(MailEditorRoute.Reply(activeFolder.id, messageId, mailbox, mode)) },
                )
                activeFolder != null -> key(activeFolder.id) {
                    ConnectedMailFolder(
                        profile, owner, generation, activeFolder.id,
                        folderKind = activeFolder.kind,
                        isCurrent = { editors.active && folderId == activeFolder.id && openedMessage == null &&
                            editors.mailRoute == null && !foldersVisible && recovery == null },
                        actionNotice = folderNotice,
                        onNewAction = { folderNotice = null },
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
    if (foldersVisible && createFolderVisible && editors.active) {
        val visibleMailboxIds = (foldersRead as? SectionRead.Data)?.value.orEmpty().mapNotNull { it.mailboxId }.toSet()
        val targets = listOf(WorkspaceMailFolderTarget(null, stringResource(R.string.mail_folder_workspace))) +
            mailboxCatalog.rows.mapNotNull { row ->
                row.address?.takeIf { it.isNotBlank() && row.mailboxId in visibleMailboxIds }
                    ?.let { WorkspaceMailFolderTarget(row.mailboxId, it) }
            }.distinctBy { it.mailboxId }
        WorkspaceMailFolderCreationDialog(
            state = creation,
            targets = targets,
            onCreate = {
                creation.start(editors.scope, authorized = { editors.active }) { id, mailbox, name ->
                    profile.createMailFolder(owner, generation, id, mailbox, name)
                }
            },
            onClose = { creation.dismiss(); createFolderVisible = false },
        )
    }
    if (foldersVisible && mailboxConnectionVisible && editors.active) {
        WorkspaceMailboxConnectionDialog(
            state = connection,
            onSubmit = { attempt, password ->
                connection.submit(editors.scope, authorized = { editors.active }, attempt, password) { params, secret ->
                    profile.connectMailMailbox(owner, generation, params, secret)
                }
            },
            onVerify = {
                connection.verify(editors.scope, authorized = { editors.active }) { attempt ->
                    profile.confirmMailMailboxConnection(owner, generation, attempt)
                }
            },
            onClose = {
                connection.dismiss()
                mailboxConnectionVisible = false
            },
        )
    }
}

@Composable
internal fun ConnectedMailFolder(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    folderId: String,
    onOpenFolders: () -> Unit,
    onOpen: ((MailMessageEntry) -> Unit)?,
    onCompose: (() -> Unit)?,
    folderKind: MailFolderKind? = null,
    isCurrent: () -> Boolean = { true },
    @StringRes actionNotice: Int? = null,
    onNewAction: () -> Unit = {},
    @StringRes title: Int = R.string.workspace_section_mail,
    @StringRes emptyLabel: Int = R.string.mail_empty,
    @StringRes navigationLabel: Int = R.string.mail_open_folders,
    showUnreadFilter: Boolean = true,
    headerContent: (@Composable () -> Unit)? = null,
    load: suspend (MailPageCursor?) -> MailFolderPage = { profile.loadMailFolder(owner, generation, folderId, it) },
) {
    var read by remember { mutableStateOf<SectionRead<List<MailMessageEntry>>>(SectionRead.Loading) }
    var cursor by remember { mutableStateOf<MailPageCursor?>(null) }
    var nextFailed by remember { mutableStateOf(false) }
    var nextLoading by remember { mutableStateOf(false) }
    var firstLoadAttempt by remember { mutableIntStateOf(0) }
    var query by rememberSaveable { mutableStateOf("") }
    var unreadOnly by rememberSaveable { mutableStateOf(false) }
    var selection by remember { mutableStateOf<String?>(null) }
    var actionBusy by remember { mutableStateOf(false) }
    var actionError by remember { mutableStateOf<Int?>(null) }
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
                    load(previous).also {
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
        nextFailed = false
        loadPage(null)
    }

    val selected = (read as? SectionRead.Data)?.value?.firstOrNull { it.id == selection }
    fun applyAction(row: MailMessageEntry, action: MailMessageAction) {
        if (actionBusy || nextLoading || !isCurrent() || selection != row.id) return
        actionBusy = true
        actionError = null
        onNewAction()
        scope.launch {
            try {
                val changed = profile.applyMailMessageAction(owner, generation, folderId, row.id, action)
                ensureActive()
                if (!isCurrent()) return@launch
                selection = null
                if (action.changesFolder()) firstLoadAttempt++ else {
                    val currentRows = (read as? SectionRead.Data)?.value.orEmpty()
                    read = SectionRead.Data(currentRows.map { if (it.id == changed.id) changed else it })
                }
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (!isCurrent()) return@launch
                actionError = issue.messageResource()
                if (issue.requiresMailRefresh()) {
                    selection = null
                    firstLoadAttempt++
                }
            } finally {
                actionBusy = false
            }
        }
    }

    val state = when (val result = read) {
        SectionRead.Loading -> MailInboxState.Loading
        is SectionRead.Failed -> {
            WorkspaceSectionProblem(
                title,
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
        selectedMessageIds = selected?.let { setOf(it.id) }.orEmpty(),
        onQueryChanged = { query = it },
        onUnreadOnlyChanged = { unreadOnly = it },
        onOpenFolders = onOpenFolders,
        onCompose = onCompose,
        onOpenMessage = onOpen?.let { open ->
            { id -> (read as? SectionRead.Data)?.value?.firstOrNull { it.id == id }?.let(open) }
        },
        onToggleSelected = if (folderKind == null) null else { id ->
            val row = (read as? SectionRead.Data)?.value?.firstOrNull { it.id == id }
            if (!actionBusy && row != null && row.delivery != MailDelivery.DRAFT) {
                selection = if (selection == id) null else id
            }
        },
        onClearSelection = { if (!actionBusy) selection = null },
        messageActions = if (selected == null || folderKind == null) null else {
            {
                WorkspaceMailActions(selected, folderKind, actionBusy || nextLoading,
                    loadTargets = { profile.loadMailMoveTargets(owner, generation, folderId, selected.id) },
                    applyAction = { applyAction(selected, it) },
                )
            }
        },
        actionError = actionError ?: actionNotice,
        title = title,
        emptyLabel = emptyLabel,
        navigationLabel = navigationLabel,
        showUnreadFilter = showUnreadFilter,
        headerContent = headerContent,
        onRetry = { firstLoadAttempt++ },
        nextPageLoading = nextLoading,
        nextPageFailed = nextFailed,
        onNextPage = cursor?.let { page ->
            {
                if (!nextLoading && !actionBusy && cursor === page && read is SectionRead.Data) {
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
    folder: MailFolderEntry,
    messageId: String,
    isCurrent: () -> Boolean,
    onBack: () -> Unit,
    onFolderChanged: (Int?) -> Unit,
    onReply: (String?, MailReplyMode) -> Unit = { _, _ -> },
) {
    val folderId = folder.id
    var attempt by remember { mutableIntStateOf(0) }
    var actionOverride by remember(attempt) { mutableStateOf<MailMessageEntry?>(null) }
    var actionError by remember { mutableStateOf<Int?>(null) }
    var actionBusy by remember { mutableStateOf(false) }
    var initialRead by remember(folderId, messageId) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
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
            val row = actionOverride ?: result.value.row
            val canMutate = row.delivery != MailDelivery.DRAFT
            LaunchedEffect(row.id) {
                if (initialRead || !canMutate || !row.unread || actionBusy) return@LaunchedEffect
                initialRead = true
                actionBusy = true
                try {
                    val changed = profile.applyMailMessageAction(owner, generation, folderId, row.id, MailMessageAction.Read(true))
                    ensureActive()
                    if (isCurrent()) actionOverride = changed
                } catch (_: SectionWriteException) {
                    // Карточка открыта. Следующее чтение получит подтверждённый флаг.
                } finally {
                    actionBusy = false
                }
            }

            fun applyAction(action: MailMessageAction) {
                if (actionBusy || !isCurrent()) return
                actionBusy = true
                actionError = null
                scope.launch {
                    try {
                        val changed = profile.applyMailMessageAction(owner, generation, folderId, row.id, action)
                        ensureActive()
                        if (!isCurrent()) return@launch
                        if (action.changesFolder()) onFolderChanged(null) else actionOverride = changed
                    } catch (issue: SectionWriteException) {
                        ensureActive()
                        if (!isCurrent()) return@launch
                        if (issue.requiresMailRefresh() && action.changesFolder()) onFolderChanged(issue.messageResource()) else {
                            actionError = issue.messageResource()
                            if (issue.requiresMailRefresh()) attempt++
                        }
                    } finally {
                        actionBusy = false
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
                actionError = actionError,
                body = {
                    key(profile, owner, generation, folderId, row.id, attempt) {
                        ConnectedMailRichBody(
                            plainText = result.value.body,
                            createRoute = { profile.mailMessageAttachmentRoute(owner, generation, folderId, row.id) },
                            isCurrent = isCurrent,
                        )
                    }
                },
                messageActions = if (!canMutate) null else {
                    {
                        WorkspaceMailActions(row, folder.kind, actionBusy,
                            loadTargets = { profile.loadMailMoveTargets(owner, generation, folderId, row.id) },
                            applyAction = ::applyAction,
                        )
                    }
                },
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
                                allowPreview = true,
                            )
                        }
                    }
                },
            )
        }
    }
}

private fun SectionWriteException.requiresMailRefresh(): Boolean =
    this is SectionWriteException.UnknownOutcome || this is SectionWriteException.Conflict || this is SectionWriteException.NotFound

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
