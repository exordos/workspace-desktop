package com.exordos.workspace.android.mail

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceDivider
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceInput
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSearchField
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceSelected
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.WorkspaceToolbarButton
import uniffi.workspace_android.MailMailboxEntry
import uniffi.workspace_android.MailboxConnectionStatus

data class MailFolder(val mailboxId: String?, val id: String, val title: String)

enum class MailDeliveryBadge(@param:StringRes val label: Int) {
    Draft(R.string.mail_delivery_draft),
    Queued(R.string.mail_delivery_queued),
    Sent(R.string.mail_delivery_sent),
    Failed(R.string.mail_delivery_failed),
    Unknown(R.string.mail_delivery_unknown),
}

data class MailMessageRow(
    val id: String,
    val sender: String,
    val subject: String,
    val preview: String?,
    val time: String?,
    val unread: Boolean,
    val starred: Boolean = false,
    val attachmentCount: Int = 0,
    val avatar: ImageBitmap? = null,
    val delivery: MailDeliveryBadge? = null,
)

data class MailMessageGroup(val id: String, val title: String, val messages: List<MailMessageRow>)

sealed interface MailInboxState {
    data object Loading : MailInboxState
    data object Failed : MailInboxState
    data class Ready(val groups: List<MailMessageGroup>) : MailInboxState
}

/** Команды передаются владельцу активного ящика, включая поиск по загруженным строкам. */
@Composable
fun WorkspaceMailInbox(
    state: MailInboxState,
    query: String,
    unreadOnly: Boolean,
    selectedMessageIds: Set<String>,
    onQueryChanged: ((String) -> Unit)?,
    onUnreadOnlyChanged: (Boolean) -> Unit,
    onOpenFolders: () -> Unit,
    onCompose: (() -> Unit)?,
    onOpenMessage: ((String) -> Unit)?,
    onToggleSelected: ((String) -> Unit)?,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    nextPageLoading: Boolean = false,
    nextPageFailed: Boolean = false,
    onNextPage: (() -> Unit)? = null,
    onClearSelection: (() -> Unit)? = null,
    messageActions: (@Composable () -> Unit)? = null,
    @StringRes actionError: Int? = null,
    @StringRes title: Int = R.string.workspace_section_mail,
    @StringRes emptyLabel: Int = R.string.mail_empty,
    @StringRes navigationLabel: Int = R.string.mail_open_folders,
    showUnreadFilter: Boolean = true,
    headerContent: (@Composable () -> Unit)? = null,
) {
    val selecting = selectedMessageIds.isNotEmpty() && onClearSelection != null
    var searchExpanded by rememberSaveable { mutableStateOf(false) }
    val searchVisible = !showUnreadFilter || searchExpanded || query.isNotEmpty()
    val searchFocus = remember { FocusRequester() }
    fun closeSearch() {
        searchExpanded = false
        onQueryChanged?.invoke("")
    }
    BackHandler(enabled = selecting) { onClearSelection?.invoke() }
    BackHandler(enabled = !selecting && showUnreadFilter && searchVisible && onQueryChanged != null) { closeSearch() }
    Column(modifier.fillMaxSize().testTag("workspaceMail")) {
        WorkspaceSectionHeader(
            title = stringResource(if (selecting) R.string.mail_selected else title),
            leading = {
                if (selecting) MailAction("×", stringResource(R.string.mail_clear_selection), checkNotNull(onClearSelection))
                else MailAction(if (navigationLabel == R.string.mail_open_folders) "☰" else "‹",
                    stringResource(navigationLabel), onOpenFolders)
            },
            trailing = messageActions ?: onCompose?.let { compose ->
                { MailAction("+", stringResource(R.string.mail_compose), compose, primary = true) }
            },
        )
        headerContent?.invoke()
        actionError?.let { MailActionError(it) }
        if (showUnreadFilter && !selecting) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 12.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                MailInboxFilter(unreadOnly, onUnreadOnlyChanged, Modifier.weight(1f))
                if (onQueryChanged != null) {
                    val searchLabel = stringResource(if (searchVisible) R.string.mail_close_search else R.string.mail_search)
                    WorkspaceToolbarButton(
                        label = searchLabel,
                        background = WorkspaceInput,
                        onClick = { if (searchVisible) closeSearch() else searchExpanded = true },
                        modifier = Modifier.testTag("mailSearchToggle"),
                        surfaceSize = 36.dp,
                    ) {
                        if (searchVisible) Text("×", Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary)
                        else Image(painterResource(R.drawable.workspace_search), null, Modifier.size(24.dp))
                    }
                }
            }
        }
        if (onQueryChanged != null && !selecting && searchVisible) {
            WorkspaceSearchField(
                query,
                onQueryChanged,
                stringResource(R.string.mail_search),
                modifier = Modifier.padding(horizontal = 12.dp).testTag("mailSearch").focusRequester(searchFocus),
            )
            LaunchedEffect(searchExpanded) { if (searchExpanded) searchFocus.requestFocus() }
        }
        when (state) {
            MailInboxState.Loading -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                CircularProgressIndicator()
            }
            MailInboxState.Failed -> Column(
                Modifier.fillMaxWidth().padding(16.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text(stringResource(R.string.mail_failed), style = WorkspaceBody)
                TextButton(onClick = onRetry) { Text(stringResource(R.string.mail_retry)) }
            }
            is MailInboxState.Ready -> {
                LazyColumn(Modifier.fillMaxWidth().padding(horizontal = 12.dp)) {
                    if (state.groups.all { it.messages.isEmpty() }) {
                        item {
                            Box(Modifier.fillMaxWidth().padding(vertical = 32.dp), contentAlignment = Alignment.Center) {
                                Text(stringResource(emptyLabel), color = WorkspaceSecondary, style = WorkspaceBody)
                            }
                        }
                    }
                    for (group in state.groups.filter { it.messages.isNotEmpty() }) {
                        item(key = "group:${group.id}") {
                            Text(
                                group.title,
                                modifier = Modifier.padding(vertical = 8.dp),
                                color = WorkspaceSecondary,
                                style = WorkspaceCaption,
                            )
                        }
                        items(group.messages, key = { "message:${it.id}" }) { message ->
                            val canOpen = selectedMessageIds.isEmpty()
                            MailRow(
                                message = message,
                                selected = message.id in selectedMessageIds,
                                onClick = if (canOpen) onOpenMessage?.let { open -> { open(message.id) } }
                                else onToggleSelected?.let { select -> { select(message.id) } },
                                onLongClick = onToggleSelected?.let { select -> { select(message.id) } },
                            )
                        }
                    }
                    if (onNextPage != null) {
                        item {
                            val label = when {
                                nextPageLoading -> R.string.mail_page_loading
                                nextPageFailed -> R.string.mail_retry
                                else -> R.string.mail_load_more
                            }
                            TextButton(
                                onClick = onNextPage,
                                enabled = !nextPageLoading,
                                modifier = Modifier.fillMaxWidth().testTag("mailMore"),
                            ) {
                                Text(stringResource(label))
                            }
                        }
                    }
                }
            }
        }
    }
}

/** Список папок текущих ящиков. Выбор возвращает устойчивый идентификатор папки и ящика. */
@Composable
fun WorkspaceMailFolders(
    folders: List<MailFolder>,
    onFolder: (MailFolder) -> Unit,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    onDrafts: (() -> Unit)? = null,
    onPending: (() -> Unit)? = null,
    onOutgoing: (() -> Unit)? = null,
    onCreateFolder: (() -> Unit)? = null,
    mailboxes: List<MailMailboxEntry> = emptyList(),
    onConnectMailbox: (() -> Unit)? = null,
    checkingMailboxConnection: Boolean = false,
    onRefresh: (() -> Unit)? = null,
    refreshFailed: Boolean = false,
) {
    BackHandler(onBack = onBack)
    Column(modifier.fillMaxSize().testTag("workspaceMailFolders")) {
        WorkspaceSectionHeader(
            stringResource(R.string.mail_open_folders),
            leading = { MailAction("‹", stringResource(R.string.mail_back), onBack) },
            trailing = onRefresh?.let { { MailAction("↻", stringResource(R.string.mailbox_refresh), it) } },
        )
        LazyColumn {
            if (refreshFailed) {
                item {
                    Text(
                        stringResource(R.string.mailbox_refresh_failed),
                        color = WorkspaceError,
                        style = WorkspaceCaption,
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                    )
                }
            }
            if (onDrafts != null) {
                item {
                    TextButton(onClick = onDrafts, modifier = Modifier.fillMaxWidth().testTag("mailDrafts")) {
                        Text(stringResource(R.string.mail_saved_drafts), style = WorkspaceLabel)
                    }
                }
            }
            if (onOutgoing != null) {
                item {
                    TextButton(onClick = onOutgoing, modifier = Modifier.fillMaxWidth().testTag("mailOutgoing")) {
                        Text(stringResource(R.string.mail_outgoing), style = WorkspaceLabel)
                    }
                }
            }
            if (onPending != null) {
                item {
                    TextButton(onClick = onPending, modifier = Modifier.fillMaxWidth().testTag("mailPendingSends")) {
                        Text(stringResource(R.string.mail_pending_sends), style = WorkspaceLabel)
                    }
                }
            }
            val knownMailboxes = mailboxes.map { it.mailboxId }.toSet()
            val foldersByMailbox = folders.groupBy { it.mailboxId }
            items(folders.filter { it.mailboxId !in knownMailboxes }, key = { "folder-${it.mailboxId}-${it.id}" }) { folder ->
                MailFolderButton(folder, onFolder)
            }
            mailboxes.forEachIndexed { index, mailbox ->
                item(key = "mailbox-${mailbox.mailboxId}") {
                    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
                        Text(
                            mailbox.address ?: stringResource(R.string.mail_outgoing_mailbox_number, index + 1),
                            color = WorkspaceText,
                            style = WorkspaceLabel,
                        )
                        Text(stringResource(mailbox.connectionStatus()), color = WorkspaceSecondary, style = WorkspaceCaption)
                    }
                }
                items(foldersByMailbox[mailbox.mailboxId].orEmpty(), key = { "folder-${it.mailboxId}-${it.id}" }) { folder ->
                    MailFolderButton(folder, onFolder)
                }
            }
            if (onCreateFolder != null) {
                item {
                    TextButton(onClick = onCreateFolder, modifier = Modifier.fillMaxWidth().testTag("mailNewFolder")) {
                        Text(stringResource(R.string.mail_folder_new), style = WorkspaceLabel)
                    }
                }
            }
            if (onConnectMailbox != null) {
                item {
                    TextButton(onClick = onConnectMailbox, modifier = Modifier.fillMaxWidth().testTag("mailConnectMailbox")) {
                        val label = if (checkingMailboxConnection) R.string.mailbox_connection_verify_action else R.string.mailbox_connection_title
                        Text(stringResource(label), style = WorkspaceLabel)
                    }
                }
            }
        }
    }
}

@Composable
private fun MailFolderButton(folder: MailFolder, onFolder: (MailFolder) -> Unit) {
    TextButton(onClick = { onFolder(folder) }, modifier = Modifier.fillMaxWidth().testTag("mailFolder-${folder.id}")) {
        Text(folder.title, color = WorkspaceText, style = WorkspaceBody)
    }
}

@StringRes
private fun MailMailboxEntry.connectionStatus(): Int = if (disabled) {
    R.string.mailbox_status_disabled
} else {
    when (status) {
        MailboxConnectionStatus.NEW -> R.string.mailbox_status_new
        MailboxConnectionStatus.SYNCING -> R.string.mailbox_status_syncing
        MailboxConnectionStatus.ACTIVE -> R.string.mailbox_status_active
        MailboxConnectionStatus.ERROR -> R.string.mailbox_status_error
        MailboxConnectionStatus.UNKNOWN -> R.string.mailbox_status_unknown
    }
}

data class MailMessageContent(
    val subject: String,
    val sender: String,
    val sentAt: String?,
    val plainText: String,
    val senderAddress: String? = null,
    val recipient: String? = null,
    val avatar: ImageBitmap? = null,
    val delivery: MailDeliveryBadge? = null,
    val attachmentCount: ULong = 0uL,
)

/** Показывает письмо и его подтверждённое представление из текущего показа. */
@Composable
fun WorkspaceMailMessage(
    content: MailMessageContent,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    onReply: (() -> Unit)? = null,
    onReplyAll: (() -> Unit)? = null,
    onForward: (() -> Unit)? = null,
    @StringRes headerTitle: Int = R.string.mail_message,
    attachments: (@Composable () -> Unit)? = null,
    messageActions: (@Composable () -> Unit)? = null,
    @StringRes actionError: Int? = null,
    body: (@Composable () -> Unit)? = null,
) {
    BackHandler(onBack = onBack)
    Column(modifier.fillMaxSize().testTag("workspaceMailMessage")) {
        WorkspaceSectionHeader(
            stringResource(headerTitle),
            leading = { MailAction("‹", stringResource(R.string.mail_back), onBack) },
            trailing = messageActions,
        )
        actionError?.let { MailActionError(it) }
        LazyColumn(Modifier.fillMaxWidth().padding(horizontal = 12.dp)) {
            item {
                Text(
                    content.subject,
                    Modifier.padding(bottom = 20.dp),
                    color = WorkspaceText,
                    style = WorkspaceLabel.copy(fontSize = 16.sp),
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    content.avatar?.let {
                        Image(it, contentDescription = null, modifier = Modifier.size(32.dp).clip(CircleShape), contentScale = ContentScale.Crop)
                    }
                    Column(Modifier.weight(1f)) {
                        Text(content.sender, color = WorkspaceText, style = WorkspaceLabel)
                        content.senderAddress?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
                        content.recipient?.let {
                            Text(stringResource(R.string.mail_to, it), color = WorkspaceSecondary, style = WorkspaceCaption)
                        }
                    }
                    content.sentAt?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
                }
                HorizontalDivider(Modifier.padding(vertical = 12.dp), color = WorkspaceDivider)
                content.delivery?.let { Text(stringResource(it.label), color = WorkspaceSecondary, style = WorkspaceCaption) }
                if (body == null) WorkspaceMailRichBody(content.plainText, null) else body()
                if (attachments != null) {
                    attachments()
                } else if (content.attachmentCount > 0uL) {
                    Text(
                        stringResource(R.string.mail_draft_attachment_summary, content.attachmentCount.toString()),
                        color = WorkspaceSecondary,
                        style = WorkspaceCaption,
                    )
                }
                Row(Modifier.fillMaxWidth().padding(vertical = 8.dp), horizontalArrangement = Arrangement.End) {
                    onReply?.let { MailAction("↶", stringResource(R.string.mail_reply), it) }
                    onReplyAll?.let { MailAction("⇇", stringResource(R.string.mail_reply_all), it) }
                    onForward?.let { MailAction("↷", stringResource(R.string.mail_forward), it) }
                }
            }
        }
    }
}

@Composable
internal fun MailActionError(@StringRes message: Int) {
    Text(stringResource(message),
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 6.dp).testTag("mailActionProblem"),
        color = WorkspaceSecondary, style = WorkspaceBody)
}

@Composable
private fun MailInboxFilter(unreadOnly: Boolean, onSelect: (Boolean) -> Unit, modifier: Modifier) {
    Row(
        modifier.selectableGroup(),
    ) {
        for (unread in listOf(false, true)) {
            val selected = unreadOnly == unread
            Box(
                Modifier.weight(1f).heightIn(min = 48.dp)
                    .testTag(if (unread) "mailUnread" else "mailAll")
                    .selectable(selected, role = Role.Tab, onClick = { onSelect(unread) }),
                contentAlignment = Alignment.Center,
            ) {
                val shape = if (unread) RoundedCornerShape(topEnd = 8.dp, bottomEnd = 8.dp)
                    else RoundedCornerShape(topStart = 8.dp, bottomStart = 8.dp)
                Box(
                    Modifier.fillMaxWidth().heightIn(min = 36.dp)
                        .background(if (selected) WorkspaceSelected else WorkspaceSurface, shape)
                        .padding(horizontal = 4.dp, vertical = 4.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        stringResource(if (unread) R.string.mail_unread else R.string.mail_all),
                        color = if (selected) WorkspaceText else WorkspaceSecondary,
                        style = WorkspaceCaption,
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun MailRow(message: MailMessageRow, selected: Boolean, onClick: (() -> Unit)?, onLongClick: (() -> Unit)?) {
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).testTag("mailRow-${message.id}")
            .background(if (selected) WorkspaceSurface else WorkspaceBackground)
            .then(if (onClick == null) Modifier else
                Modifier.combinedClickable(role = Role.Button, onClick = onClick, onLongClick = onLongClick))
            .padding(vertical = 8.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Box(
                Modifier.size(6.dp).clip(CircleShape)
                    .background(if (message.unread) WorkspaceAccent else WorkspaceBackground),
            )
            message.avatar?.let {
                Image(it, contentDescription = null, modifier = Modifier.size(32.dp).clip(CircleShape), contentScale = ContentScale.Crop)
            }
            Text(message.sender, Modifier.weight(1f), color = WorkspaceText, style = if (message.unread) WorkspaceLabel else WorkspaceBody)
            if (message.starred) {
                val label = stringResource(R.string.mail_starred)
                Text("☆", Modifier.semantics { contentDescription = label }, color = WorkspaceSecondary, style = WorkspaceBody)
            }
            if (message.attachmentCount > 0) Text(message.attachmentCount.toString(), color = WorkspaceSecondary, style = WorkspaceCaption)
        }
        Column(Modifier.padding(start = 14.dp)) {
            Text(message.subject, color = WorkspaceText, style = WorkspaceBody, maxLines = 1, overflow = TextOverflow.Ellipsis)
            message.delivery?.let { Text(stringResource(it.label), color = WorkspaceSecondary, style = WorkspaceCaption) }
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    message.preview.orEmpty(),
                    Modifier.weight(1f),
                    color = WorkspaceSecondary,
                    style = WorkspaceCaption,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                message.time?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
            }
        }
    }
    HorizontalDivider(Modifier.padding(start = 14.dp), color = WorkspaceDivider)
}

@Composable
private fun MailAction(glyph: String, label: String, onClick: () -> Unit, primary: Boolean = false) {
    WorkspaceToolbarButton(label, if (primary) WorkspaceAccent else WorkspaceBackground, onClick) {
        Text(
            glyph,
            modifier = Modifier.clearAndSetSemantics {},
            color = if (primary) WorkspaceBackground else WorkspaceSecondary,
            style = WorkspaceLabel.copy(fontSize = 20.sp),
        )
    }
}
