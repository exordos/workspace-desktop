package com.exordos.workspace.android.chat

import androidx.compose.runtime.Composable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.ConnectedWorkspaceAttachmentPreview
import com.exordos.workspace.android.shell.CoreWorkspacePreview
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceLeaveEditorDialog
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.readWorkspaceSection
import com.exordos.workspace.android.shell.rememberWorkspaceDocumentExport
import com.exordos.workspace.android.shell.rememberWorkspaceDocumentPicker
import com.exordos.workspace.android.shell.saveWorkspaceAttachment
import com.exordos.workspace.android.shell.toProblem
import java.time.Instant
import java.time.LocalDate
import java.io.IOException
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import java.time.format.FormatStyle
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import uniffi.workspace_android.ChatConversation
import uniffi.workspace_android.AttachmentException
import uniffi.workspace_android.WorkspaceAttachmentInfo
import uniffi.workspace_android.ChatConversationSnapshot
import uniffi.workspace_android.ChatDetails
import uniffi.workspace_android.ChatMessageEntry
import uniffi.workspace_android.ChatMessageDelivery as CoreDelivery
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile
import uniffi.workspace_android.chatDefaultQuickReactions
import uniffi.workspace_android.chatQuickReactions

/** Привязывает чтение и устойчивую исходящую очередь к нативной истории одного маршрута. */
@Composable
internal fun ConnectedChatConversation(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    streamId: String,
    topicId: String?,
    editors: WorkspaceEditingSession,
    title: String,
    subtitle: String?,
    topicColor: Color?,
    peerAvatar: ImageBitmap?,
    forwardTargets: List<ChatForwardTarget>,
    authorNames: Map<String, String> = emptyMap(),
    topicResolved: Boolean = false,
    onBack: () -> Unit,
) {
    key(editors, streamId, topicId) {
        val draft = remember { editors.chatDraft(streamId, topicId) }
        ChatConversationContent(
            profile, owner, generation, streamId, topicId, editors, draft, title, subtitle,
            topicColor, peerAvatar, forwardTargets, authorNames, topicResolved,
        ) {
            editors.releaseChatDraft(streamId, topicId, draft)
            onBack()
        }
    }
}

@Composable
private fun ChatConversationContent(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    streamId: String,
    topicId: String?,
    editors: WorkspaceEditingSession,
    draft: ChatDraftSession,
    title: String,
    subtitle: String?,
    topicColor: Color?,
    peerAvatar: ImageBitmap?,
    forwardTargets: List<ChatForwardTarget>,
    authorNames: Map<String, String>,
    topicResolved: Boolean,
    onBack: () -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    var handle by remember { mutableStateOf<ChatConversation?>(null) }
    var snapshot by remember { mutableStateOf<ChatConversationSnapshot?>(null) }
    var snapshotSerial by remember { mutableLongStateOf(0L) }
    var problem by remember { mutableStateOf<SectionProblem?>(null) }
    var leaving by remember { mutableStateOf(false) }
    var confirmLeave by remember { mutableStateOf(false) }
    var confirmAttachmentLeave by remember { mutableStateOf(false) }
    var visibleMessages by remember { mutableStateOf(emptySet<String>()) }
    var pagingBusy by remember { mutableStateOf(false) }
    var unreadJump by remember(handle) { mutableStateOf<Pair<String, Long>?>(null) }
    var unreadBoundary by remember(handle) { mutableStateOf<String?>(null) }
    var unreadNotice by remember(handle) { mutableStateOf<Int?>(null) }
    var extraNotice by remember(handle) { mutableStateOf<Int?>(null) }
    var stickersOpen by rememberSaveable(editors.presentationKey, streamId, topicId) { mutableStateOf(false) }
    var pollOpen by rememberSaveable(editors.presentationKey, streamId, topicId) { mutableStateOf(false) }
    var pollVoters by remember(handle) { mutableStateOf<ChatPollOptionTarget?>(null) }
    var commandProblem by remember { mutableStateOf<Int?>(null) }
    var composingAction by remember { mutableStateOf<Pair<ChatMessageAction, ChatMessageEntry>?>(null) }
    var actionText by remember { mutableStateOf("") }
    var acting by remember { mutableStateOf(false) }
    var actionUncertain by remember { mutableStateOf(false) }
    var reactionPicker by remember { mutableStateOf<String?>(null) }
    var peerDetails by rememberSaveable { mutableStateOf(false) }
    var showCalls by remember(handle) { mutableStateOf(false) }
    var selectedCall by remember(handle) { mutableStateOf<WorkspaceCallListItem?>(null) }
    val historyViewState = rememberSaveableStateHolder()
    var forwardPicker by remember(handle) { mutableStateOf<String?>(null) }
    val forward = remember(editors, streamId, topicId) { editors.chatForward(streamId, topicId) }
    val pollSubmission = remember(editors, streamId, topicId) { editors.chatPoll(streamId, topicId) }
    val stickerSubmission = remember(editors, streamId, topicId) { editors.chatStickerSubmission(streamId, topicId) }
    val scope = rememberCoroutineScope()
    val resolver = LocalContext.current.contentResolver
    val files = remember(handle) { ChatComposerFiles(scope) }
    DisposableEffect(files) { onDispose { files.clear() } }
    var choosing by remember(handle) { mutableStateOf(false) }
    val chooseFile = rememberWorkspaceDocumentPicker { uri ->
        val requested = choosing
        choosing = false
        val current = handle
        if (requested && uri != null && current != null && editors.active && !draft.sending) {
            files.add(editors, current, resolver, uri)
        }
    }
    var pendingFile by remember(handle) { mutableStateOf<Pair<String, WorkspaceAttachmentInfo>?>(null) }
    var filePreview by remember(handle) { mutableStateOf<Pair<String, WorkspaceAttachmentInfo>?>(null) }
    var exportJob by remember { mutableStateOf<kotlinx.coroutines.Job?>(null) }
    var exporting by remember { mutableStateOf(false) }
    val saveFile = rememberWorkspaceDocumentExport { destination ->
        val requested = pendingFile
        val source = handle
        pendingFile = null
        if (destination == null || requested == null || source == null || !editors.active) false else {
            exporting = true
            exportJob = scope.launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    saveWorkspaceAttachment(resolver, destination, { editors.active && handle === source }) {
                        source.openAttachment(requested.first, requested.second.id)
                    }
                } catch (_: AttachmentException) {
                    ensureActive()
                    commandProblem = R.string.chat_attachment_save_failed
                } catch (_: IOException) {
                    ensureActive()
                    commandProblem = R.string.chat_attachment_save_failed
                } catch (_: SecurityException) {
                    ensureActive()
                    commandProblem = R.string.chat_attachment_save_failed
                } finally {
                    exporting = false
                }
            }
            true
        }
    }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var resumed by remember(lifecycle) { mutableStateOf(lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) }
    DisposableEffect(lifecycle) {
        val observer = LifecycleEventObserver { _, _ ->
            resumed = lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(profile, owner, generation, streamId, topicId, attempt) {
        problem = null
        var acquired: ChatConversation? = null
        try {
            when (val opening = readWorkspaceSection {
                withContext(NonCancellable) {
                    profile.openChatConversation(owner, generation, streamId, topicId).also { acquired = it }
                }
            }) {
                SectionRead.Loading -> Unit
                is SectionRead.Failed -> problem = opening.problem
                is SectionRead.Data -> {
                    handle = opening.value
                    try {
                        draft.load(opening.value::loadTextDraft)
                        ensureActive()
                    } catch (issue: SectionReadException) {
                        ensureActive()
                        if (issue !is SectionReadException.Unavailable) throw issue
                        problem = issue.toProblem()
                    }
                    while (true) {
                        val next = opening.value.next() ?: break
                        ensureActive()
                        snapshot = next
                        snapshotSerial++
                    }
                    ensureActive()
                    snapshot = null
                    problem = SectionProblem.Stale
                }
            }
        } catch (error: SectionReadException) {
            ensureActive()
            problem = error.toProblem()
            if (problem != SectionProblem.Unavailable) snapshot = null
        } finally {
            handle = null
            acquired?.let { conversation ->
                try {
                    if (draft.needsFlush || draft.sending) {
                        // Сохраняем последний ввод при пересоздании/уходе, пока нативный handle ещё открыт.
                        withContext(NonCancellable) {
                            draft.flush { value, revision ->
                                if (!editors.active) throw SectionWriteException.StaleSession()
                                conversation.saveTextDraft(value, revision)
                            }
                        }
                    }
                } catch (_: SectionWriteException) {
                    // При недоступном Core текст остаётся в памяти именно этого разговора.
                } finally {
                    conversation.stop()
                    conversation.close()
                }
            }
        }
    }

    fun send(current: ChatConversation) {
        if (draft.sending || draft.uncertain || !files.ready || (draft.text.isBlank() && !files.any)) return
        val text = draft.text
        val attachments = files.takeForSend()
        draft.sending = true
        draft.sendProblem = null
        commandProblem = null
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                // Сохраняем итог постановки в очередь вместе с редакцией, в том числе при повороте.
                withContext(NonCancellable) {
                    var queued = false
                    try {
                        if (attachments.isEmpty()) draft.send(text, current::saveTextDraft, current::sendTextWithDraft)
                        else {
                            draft.sendAttachments(text, current::saveTextDraft) { value, saved ->
                                current.sendTextWithAttachments(value, attachments, saved)
                            }
                            queued = true
                            files.accepted(attachments)
                        }
                    } catch (error: SectionWriteException) {
                        draft.uncertain = error is SectionWriteException.UnknownOutcome
                        draft.sendProblem = error.messageResource()
                    } catch (error: AttachmentException) {
                        draft.uncertain = error is AttachmentException.UnknownOutcome
                        draft.sendProblem = if (draft.uncertain) R.string.chat_attachment_send_unknown
                            else R.string.chat_attachment_send_failed
                    } finally {
                        if (!queued && attachments.isNotEmpty()) files.rejected(attachments)
                    }
                }
            } finally {
                draft.sending = false
            }
        }
    }

    fun changeHistory(action: suspend () -> Unit) {
        if (pagingBusy) return
        pagingBusy = true
        commandProblem = null
        scope.launch {
            try {
                val result = readWorkspaceSection(action)
                if (result is SectionRead.Failed) {
                    if (result.problem == SectionProblem.Unavailable) commandProblem = R.string.chat_history_failed
                    else problem = result.problem
                }
            } finally {
                pagingBusy = false
            }
        }
    }

    fun openFirstUnread(current: ChatConversation) {
        if (pagingBusy || unreadJump != null || !editors.active || handle !== current) return
        val nextSnapshot = snapshotSerial + 1
        unreadNotice = null
        changeHistory {
            val anchor = current.focusFirstUnread()
            currentCoroutineContext().ensureActive()
            if (!editors.active || handle !== current) return@changeHistory
            when {
                anchor == null -> unreadNotice = R.string.chat_unread_empty
                !anchor.inWindow -> unreadNotice = R.string.chat_unread_unavailable
                else -> {
                    unreadBoundary = anchor.messageId
                    unreadJump = anchor.messageId to nextSnapshot
                }
            }
        }
    }

    LaunchedEffect(unreadJump) {
        val requested = unreadJump ?: return@LaunchedEffect
        delay(3_000)
        if (unreadJump == requested) {
            unreadJump = null
            unreadNotice = R.string.chat_unread_unavailable
        }
    }

    fun runAction(verifyBeforeRepeating: Boolean = false, block: suspend () -> Unit) {
        if (acting) return
        acting = true
        commandProblem = null
        forward.clearResult()
        scope.launch {
            try {
                block()
                ensureActive()
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (verifyBeforeRepeating && issue is SectionWriteException.UnknownOutcome) {
                    actionUncertain = true
                }
                commandProblem = issue.messageResource()
            } finally {
                acting = false
            }
        }
    }

    val current = handle
    val failure = problem
    val data = snapshot
    var details by remember(profile, owner, generation, streamId, current) {
        mutableStateOf<ChatDetails?>(null)
    }
    LaunchedEffect(profile, owner, generation, streamId, current) {
        if (current != null) {
            val result = readWorkspaceSection { profile.loadChatDetails(owner, generation, streamId) }
            ensureActive()
            details = (result as? SectionRead.Data)?.value?.takeIf { it.streamId == streamId }
        }
    }
    val memberNames = remember(details, authorNames) {
        val members = details?.members.orEmpty().mapNotNull { member ->
            member.displayName?.takeIf(String::isNotBlank)?.let { member.userId to it }
        }.toMap()
        authorNames + members
    }
    val peer = details?.takeIf { topicId == null }
    fun senderName(id: String?): String? = id?.let { author ->
        if (peer?.directPeerId == author) peer.title.takeIf(String::isNotBlank) ?: memberNames[author]
        else memberNames[author]
    }
    val eligible = remember(data, visibleMessages) {
        data?.rows.orEmpty().filter {
            it.id in visibleMessages && it.read == false && it.delivery == CoreDelivery.CONFIRMED
        }.map { it.id }
    }
    val historyExposed = resumed && !peerDetails && !showCalls && filePreview == null &&
        !stickersOpen && !pollOpen && pollVoters == null
    LaunchedEffect(current, historyExposed, pagingBusy, unreadJump, eligible) {
        if (current != null && historyExposed && !pagingBusy && unreadJump == null && eligible.isNotEmpty()) {
            try {
                current.markVisibleMessages(eligible)
            } catch (_: SectionWriteException) {
                // Следующий показ или снимок позволит Core повторить отметку.
            }
        }
    }
    LaunchedEffect(current, draft.text, draft.ready, data?.composerAvailable, resumed, draft.sending, leaving) {
        if (current != null && draft.ready && data?.composerAvailable == true && !draft.sending && !leaving) {
            if (resumed) delay(300)
            try {
                withContext(NonCancellable) { draft.flush(current::saveTextDraft) }
            } catch (issue: SectionWriteException) {
                ensureActive()
                commandProblem = issue.messageResource()
            }
        }
    }

    fun leave(discardAttachments: Boolean = false) {
        if (leaving || draft.sending || acting) return
        if (composingAction != null) {
            composingAction = null
            actionText = ""
            actionUncertain = false
            return
        }
        if (files.any && !discardAttachments) {
            confirmAttachmentLeave = true
            return
        }
        if (discardAttachments) files.clear()
        if (!draft.needsFlush) {
            onBack()
        } else if (current == null || data?.composerAvailable != true) {
            confirmLeave = true
        } else {
            leaving = true
            scope.launch {
                try {
                    withContext(NonCancellable) { draft.flush(current::saveTextDraft) }
                    ensureActive()
                    onBack()
                } catch (issue: SectionWriteException) {
                    ensureActive()
                    commandProblem = issue.messageResource()
                    confirmLeave = true
                } finally {
                    leaving = false
                }
            }
        }
    }
    if (peerDetails) {
        ConnectedChatDetails(
            profile, owner, generation, streamId, peerAvatar,
            onBack = { peerDetails = false },
            peer = true,
        )
        return
    }
    if (failure != null && (data == null || failure != SectionProblem.Unavailable)) {
        WorkspaceSectionProblem(
            R.string.workspace_section_chat, failure,
            onRetry = { attempt++ }, onBack = { leave() },
        )
        return
    }
    val unsupported = stringResource(R.string.chat_message_unsupported)
    val locale = LocalConfiguration.current.locales[0]
    val timeZone = ZoneId.systemDefault()
    val timeFormatter = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale)
    val dayFormatter = DateTimeFormatter.ofPattern("d MMMM", locale)
    val rows = data?.rows.orEmpty().asReversed().map { row ->
        val sent = row.sentAt?.let { stamp ->
            try {
                Instant.parse(stamp).atZone(timeZone)
            } catch (_: DateTimeParseException) {
                null
            }
        }
        sent?.toLocalDate() to ChatHistoryRow.Message(
            id = row.id,
            sender = if (row.own) null else senderName(row.authorId),
            body = chatMessageText(row.displayBody, row.attachments.isNotEmpty(), row.forwards.isNotEmpty(), unsupported),
            attachments = row.attachments,
            quotes = row.quotes.map { ChatQuoteUi(it.author, it.excerpt) },
            forwards = row.forwards.map { ChatForwardUi(it.author, it.source, it.body) },
            starred = row.starred == true,
            callId = row.callId,
            stickerId = row.stickerId,
            poll = row.poll,
            renderFormatting = row.nativeFormatting && row.displayBody != null,
            timeLabel = sent?.let(timeFormatter::format),
            own = row.own,
            authorId = row.authorId,
            avatar = peerAvatar?.takeIf { !row.own && row.authorId != null && peer?.directPeerId == row.authorId },
            reactions = row.reactions.map { ChatReactionUi(it.emoji, it.glyph, it.count, it.isOwn) },
            delivery = when (row.delivery) {
                CoreDelivery.CONFIRMED -> if (row.own) ChatMessageDelivery.Confirmed else null
                CoreDelivery.WAITING, CoreDelivery.SENDING -> ChatMessageDelivery.Sending
                CoreDelivery.FAILED -> ChatMessageDelivery.Failed
                CoreDelivery.UNCERTAIN -> ChatMessageDelivery.Uncertain
            },
        )
    }
    val messages = chatRowsWithDates(rows, dayFormatter)
    val quickReactions = remember(current) { if (current == null) emptyList() else chatDefaultQuickReactions() }
    val context = composingAction
    val stickerLoader = remember(current) { current?.let { it::loadChatSticker } }
    val extrasAllowed = context == null && current != null && !draft.sending && !draft.uncertain && !acting && !leaving
    val actionFlags = data?.rows.orEmpty().associate { row ->
        row.id to buildSet {
            if (row.canReply && !topicResolved) add(ChatMessageAction.Reply)
            if (row.canReact) add(ChatMessageAction.React)
            if (row.canEdit && row.attachments.isEmpty()) add(ChatMessageAction.Edit)
            if (row.canDelete && !row.deletionPending) add(ChatMessageAction.Delete)
            if (row.canStar) add(if (row.starred == true) ChatMessageAction.Unstar else ChatMessageAction.Star)
            if (row.canForward && !forward.pending && forward.canForward(row.id)) add(ChatMessageAction.Forward)
        }
    }

    fun applyMessageAction(id: String, action: ChatMessageAction) {
        if (current == null || acting || action !in actionFlags[id].orEmpty()) return
        val row = data?.rows?.firstOrNull { it.id == id } ?: return
        when (action) {
            ChatMessageAction.Reply, ChatMessageAction.Edit -> {
                composingAction = action to row
                actionText = if (action == ChatMessageAction.Edit) row.body.orEmpty() else ""
                actionUncertain = false
            }
            ChatMessageAction.React -> reactionPicker = id
            ChatMessageAction.Delete -> runAction { current.deleteTextMessage(id) }
            ChatMessageAction.Star, ChatMessageAction.Unstar ->
                runAction { current.setMessageStar(id, action == ChatMessageAction.Star) }
            ChatMessageAction.Forward -> forwardPicker = id
        }
    }

    fun submitComposer() {
        if (current == null || acting || draft.sending || leaving) return
        val activeAction = composingAction
        if (activeAction == null) {
            if (!topicResolved) send(current)
            return
        }
        if (actionText.isBlank() || actionUncertain) return
        val text = actionText
        val (action, message) = activeAction
        if (action !in actionFlags[message.id].orEmpty()) return
        runAction(verifyBeforeRepeating = true) {
            if (action == ChatMessageAction.Reply) {
                current.replyText(message.id, text)
            } else {
                val expected = message.body ?: return@runAction
                current.editTextMessage(message.id, expected, message.updatedAt, text)
            }
            currentCoroutineContext().ensureActive()
            composingAction = null
            actionText = ""
            actionUncertain = false
        }
    }

    val canOpenCalls = current != null && data?.callsAvailable == true && failure == null && !leaving
    val dateFormat = remember(locale) {
        DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)
            .withLocale(locale).withZone(ZoneId.systemDefault())
    }
    val callsSource = remember(current, dateFormat) { current?.let { WorkspaceCoreCallsSource(it, dateFormat) } }
    val callChecks = remember(current) { WorkspaceCallCardChecks() }
    val visibleCalls = remember(data, visibleMessages) {
        data?.rows.orEmpty().filter { it.id in visibleMessages }.mapNotNull { it.callId }.distinct()
    }
    callChecks.Observe(callsSource, visibleCalls, canOpenCalls && resumed && !showCalls && !peerDetails) {
        editors.active && current === handle && snapshot?.callsAvailable == true
    }
    LaunchedEffect(canOpenCalls) {
        if (!canOpenCalls) {
            showCalls = false
            selectedCall = null
        }
    }
    if (showCalls && canOpenCalls && callsSource != null) {
        ConnectedWorkspaceCalls(
            source = callsSource,
            knownCall = selectedCall,
            isCurrent = { editors.active && current === handle && snapshot?.callsAvailable == true },
            editors = editors,
            creationId = { editors.callCreationId(streamId, topicId) },
            clearCreation = { editors.confirmCallCreated(streamId, topicId, it) },
            onBack = {
                showCalls = false
                selectedCall = null
                callChecks.refreshOpenCalls()
            },
        )
        return
    }

    historyViewState.SaveableStateProvider("history") {
        ChatConversationScreen(
            state = ChatConversationState(
                title = title,
                subtitle = subtitle,
                status = when {
                    failure != null -> ChatCatalogStatus.Failed
                    data == null -> ChatCatalogStatus.Loading
                    else -> ChatCatalogStatus.Ready
                },
                newestFirst = messages,
                draft = if (context == null) draft.text else actionText,
                canSend = current != null && !draft.sending && !acting && !leaving &&
                    (if (context == null) !draft.uncertain && files.ready else
                        !actionUncertain && context.first in actionFlags[context.second.id].orEmpty()),
                composerVisible = context != null || (!topicResolved && data?.composerAvailable == true && draft.ready),
                topicResolved = topicResolved,
                topicColor = topicColor,
                formattingAvailable = current != null && data?.formattingAvailable == true && !draft.sending && !draft.uncertain &&
                    !acting && !leaving && !actionUncertain,
            ),
            onBack = { leave() },
            onDraftChanged = {
                if (!leaving && context == null) {
                    draft.change(it)
                    if (!draft.uncertain) {
                        draft.sendProblem = null
                        commandProblem = null
                    }
                } else if (!leaving && !acting && !actionUncertain) {
                    actionText = it
                    commandProblem = null
                }
            },
            onSend = ::submitComposer,
            onCalls = if (canOpenCalls) ({ selectedCall = null; showCalls = true }) else null,
            onCall = if (canOpenCalls) ({ id ->
                selectedCall = WorkspaceCallListItem(id, rows.firstOrNull { (_, row) -> row.callId == id }?.second?.timeLabel)
                showCalls = true
            }) else null,
            callStatuses = if (canOpenCalls) callChecks.statuses else emptyMap(),
            onCallRetry = if (canOpenCalls) callChecks::retry else null,
            onRetry = { attempt++ },
            onLoadEarlier = current?.takeIf { data?.hasOlder == true }
                ?.let { { changeHistory(it::loadOlder) } },
            onLoadLater = current?.takeIf { data?.hasNewer == true }
                ?.let { { changeHistory(it::loadNewer) } },
            onFindUnread = current?.takeIf { data != null }
                ?.let { { openFirstUnread(it) } },
            historyActionBusy = pagingBusy || unreadJump != null,
            unreadBoundary = unreadBoundary,
            jumpToUnread = unreadJump?.takeIf { snapshotSerial >= it.second }?.first,
            onUnreadPositioned = { id, visible ->
                if (unreadJump?.first == id) {
                    visibleMessages = visible
                    unreadJump = null
                }
            },
            loadSticker = stickerLoader,
            onAddSticker = if (extrasAllowed && data?.stickersAvailable == true) ({ stickersOpen = true }) else null,
            onAddPoll = if (extrasAllowed && data?.pollsAvailable == true) ({ pollOpen = true }) else null,
            onPollVote = if (current == null || acting) null else { target ->
                if (editors.active && handle === current && data?.rows.orEmpty().any { row ->
                        val poll = row.poll
                        row.id == target.messageId && poll?.canVote == true && poll.questions.any { question ->
                            question.id == target.questionId && question.options.any { it.id == target.optionId && it.selected == target.selected }
                        }
                    }
                ) {
                    runAction { current.voteInChatPoll(target.messageId, target.questionId, target.optionId, !target.selected) }
                }
            },
            onPollVoters = if (current == null) null else ({ target: ChatPollOptionTarget -> pollVoters = target }),
            commandProblem = (commandProblem ?: draft.sendProblem ?: forward.failure)?.let { stringResource(it) },
            commandNotice = when {
                topicResolved && context?.first == ChatMessageAction.Reply -> stringResource(R.string.chat_conversation_resolved)
                forward.pending -> stringResource(R.string.chat_forward_queueing)
                forward.queued -> stringResource(R.string.chat_forward_queued)
                extraNotice != null -> extraNotice?.let { stringResource(it) }
                unreadNotice != null -> unreadNotice?.let { stringResource(it) }
                else -> null
            },
            onVisibleMessages = { visibleMessages = it },
            actions = if (acting) emptyMap() else actionFlags,
            onMessageAction = ::applyMessageAction,
            composerContext = context?.let { (action, row) ->
                ChatComposeContext(action, row.displayBody.orEmpty(), senderName(row.authorId))
            },
            quickReactions = quickReactions,
            onCancelComposerContext = if (context != null && !acting) {
                {
                    composingAction = null
                    actionText = ""
                    actionUncertain = false
                }
            } else null,
            onReaction = { messageId, emoji ->
                if (current != null && ChatMessageAction.React in actionFlags[messageId].orEmpty()) {
                    runAction { current.toggleReaction(messageId, emoji) }
                }
            },
            preparedFiles = if (context == null) files.previews else emptyList(),
            onAttach = if (context == null && current != null && data?.attachmentsAvailable == true &&
                !draft.sending && !draft.uncertain && !choosing && !leaving) {
                {
                    if (!choosing && !draft.sending && !leaving) {
                        choosing = true
                        if (!chooseFile()) {
                            choosing = false
                            commandProblem = R.string.chat_attachment_picker_unavailable
                        }
                    }
                }
            } else null,
            onRemoveAttachment = (files::remove).takeUnless { draft.sending },
            onSaveAttachment = if (current != null && !exporting && pendingFile == null) {
                { messageId, file ->
                    if (!exporting && pendingFile == null) {
                        pendingFile = messageId to file
                        commandProblem = null
                        saveFile(file)
                    }
                }
            } else null,
            onPreviewAttachment = if (current != null && !exporting && pendingFile == null) {
                { messageId, file ->
                    if (editors.active && filePreview == null) filePreview = messageId to file
                }
            } else null,
            onCancelAttachmentSave = if (exporting) ({ exportJob?.cancel() }) else null,
            onPeerDetails = if (topicId == null && current != null) {
                {
                    if (!choosing && pendingFile == null && !exporting && !acting && !leaving) {
                        visibleMessages = emptySet()
                        peerDetails = true
                    }
                }
            } else null,
        )
    }
    val selectedPreview = filePreview
    if (selectedPreview != null && current != null) {
        key(selectedPreview.first, selectedPreview.second.id) {
            ConnectedWorkspaceAttachmentPreview(
                file = selectedPreview.second,
                isCurrent = { editors.active && current === handle && filePreview == selectedPreview },
                open = { CoreWorkspacePreview(current.openAttachmentPreview(selectedPreview.first, selectedPreview.second.id)) },
                onClose = { filePreview = null },
            )
        }
    }
    val stickersAllowed = data?.stickersAvailable == true
    val pollsAllowed = data?.pollsAvailable == true
    LaunchedEffect(stickersAllowed, pollsAllowed, data != null) {
        if (data != null && !stickersAllowed) stickersOpen = false
        if (data != null && !pollsAllowed) pollOpen = false
    }
    LaunchedEffect(pollSubmission.completed) {
        if (pollSubmission.completed) {
            pollOpen = false
            extraNotice = R.string.chat_poll_sent
            pollSubmission.consumeCompletion()
        }
    }
    if (stickersOpen && current != null && stickerLoader != null && stickersAllowed) {
        ChatStickerPicker(
            list = current::listChatStickers,
            load = stickerLoader,
            favorite = current::setChatStickerFavorite,
            send = { current.sendChatSticker(it) },
            onSent = {
                stickersOpen = false
                extraNotice = R.string.chat_sticker_queued
            },
            onDismiss = { stickersOpen = false },
            submission = stickerSubmission,
            submissionScope = editors.scope,
        )
    }
    if (pollOpen && current != null && pollsAllowed) {
        ChatPollComposer(
            state = pollSubmission,
            onSubmit = {
                if (editors.active && handle === current) {
                    pollSubmission.submit(editors.scope, current::prepareChatPoll) { current.sendChatPoll(it) }
                }
            },
            onDismiss = { pollOpen = false },
        )
    }
    val voterTarget = pollVoters
    val votersAllowed = voterTarget != null && data?.rows.orEmpty().any { row ->
        row.id == voterTarget.messageId && row.poll?.questions.orEmpty().any { question ->
            question.id == voterTarget.questionId && question.options.any { it.id == voterTarget.optionId && it.canInspectVoters }
        }
    }
    LaunchedEffect(votersAllowed) { if (!votersAllowed) pollVoters = null }
    if (current != null && voterTarget != null && votersAllowed) {
        ChatPollVotersDialog(
            target = voterTarget,
            load = { marker ->
                current.loadChatPollVoters(voterTarget.messageId, voterTarget.questionId, voterTarget.optionId, marker)
            },
            onDismiss = { pollVoters = null },
        )
    }
    val forwarding = forwardPicker
    if (forwarding != null && current != null && ChatMessageAction.Forward in actionFlags[forwarding].orEmpty()) {
        ChatForwardDialog(
            targets = forwardTargets,
            onDismiss = { forwardPicker = null },
            onConfirm = { target ->
                if (forwardPicker == forwarding && editors.active && !acting && target in forwardTargets) {
                    forwardPicker = null
                    commandProblem = null
                    forward.send(editors.scope, forwarding) {
                        current.forwardMessage(forwarding, target.streamId, target.topicId)
                    }
                }
            },
        )
    }
    if (confirmAttachmentLeave) {
        AlertDialog(
            onDismissRequest = { confirmAttachmentLeave = false },
            title = { Text(stringResource(R.string.chat_attachment_discard_title)) },
            text = { Text(stringResource(R.string.chat_attachment_discard_body)) },
            confirmButton = {
                TextButton(onClick = { confirmAttachmentLeave = false; leave(discardAttachments = true) }) {
                    Text(stringResource(R.string.chat_attachment_discard_exit))
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmAttachmentLeave = false }) { Text(stringResource(R.string.chat_message_cancel)) }
            },
        )
    }
    if (confirmLeave) {
        WorkspaceLeaveEditorDialog(
            uncertain = draft.uncertain,
            onContinueEditing = { confirmLeave = false },
            onLeave = {
                draft.discardUnsaved()
                onBack()
            },
        )
    }
    val reactingTo = reactionPicker
    if (reactingTo != null && current != null && ChatMessageAction.React in actionFlags[reactingTo].orEmpty()) {
        val options = remember { chatQuickReactions() }
        AlertDialog(
            onDismissRequest = { reactionPicker = null },
            title = { Text(stringResource(R.string.chat_message_react)) },
            text = {
                LazyVerticalGrid(GridCells.Adaptive(48.dp), modifier = Modifier.heightIn(max = 320.dp)) {
                    items(options, key = { it.emoji }) { option ->
                        TextButton(onClick = {
                            reactionPicker = null
                            runAction { current.toggleReaction(reactingTo, option.emoji) }
                        }) { Text(option.glyph) }
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = { reactionPicker = null }) { Text(stringResource(R.string.chat_message_cancel)) }
            },
        )
    }
}

/** Вставляет метку после старейшей строки каждой даты в списке от новых к старым. */
internal fun chatRowsWithDates(
    rows: List<Pair<LocalDate?, ChatHistoryRow.Message>>,
    formatter: DateTimeFormatter,
): List<ChatHistoryRow> = buildList {
    var dayTail: Pair<LocalDate, String>? = null
    for ((day, message) in rows) {
        val previous = dayTail
        if (day != null) {
            if (previous != null && previous.first != day) {
                add(ChatHistoryRow.DateDivider(previous.second, formatter.format(previous.first)))
            }
            dayTail = day to message.id
        }
        add(message)
    }
    dayTail?.let { (day, messageId) -> add(ChatHistoryRow.DateDivider(messageId, formatter.format(day))) }
}

/** У сообщения с карточками может отсутствовать отдельное текстовое тело. */
internal fun chatMessageText(text: String?, hasAttachments: Boolean, hasForwards: Boolean, unsupported: String): String =
    text ?: if (hasAttachments || hasForwards) "" else unsupported
