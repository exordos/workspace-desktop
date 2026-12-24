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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceLeaveEditorDialog
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.readWorkspaceSection
import com.exordos.workspace.android.shell.toProblem
import java.time.Instant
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
import uniffi.workspace_android.ChatConversationSnapshot
import uniffi.workspace_android.ChatMessageEntry
import uniffi.workspace_android.ChatMessageDelivery as CoreDelivery
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile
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
    onBack: () -> Unit,
) {
    key(editors, streamId, topicId) {
        val draft = remember { editors.chatDraft(streamId, topicId) }
        ChatConversationContent(profile, owner, generation, streamId, topicId, editors, draft, title, subtitle) {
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
    onBack: () -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    var handle by remember { mutableStateOf<ChatConversation?>(null) }
    var snapshot by remember { mutableStateOf<ChatConversationSnapshot?>(null) }
    var problem by remember { mutableStateOf<SectionProblem?>(null) }
    var leaving by remember { mutableStateOf(false) }
    var confirmLeave by remember { mutableStateOf(false) }
    var visibleMessages by remember { mutableStateOf(emptySet<String>()) }
    var pagingBusy by remember { mutableStateOf(false) }
    var commandProblem by remember { mutableStateOf<Int?>(null) }
    var composingAction by remember { mutableStateOf<Pair<ChatMessageAction, ChatMessageEntry>?>(null) }
    var actionText by remember { mutableStateOf("") }
    var acting by remember { mutableStateOf(false) }
    var actionUncertain by remember { mutableStateOf(false) }
    var reactionPicker by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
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
        if (draft.sending || draft.uncertain || draft.text.isBlank()) return
        val text = draft.text
        draft.sending = true
        draft.sendProblem = null
        commandProblem = null
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                // Сохраняем итог постановки в очередь вместе с редакцией, в том числе при повороте.
                withContext(NonCancellable) {
                    try {
                        draft.send(text, current::saveTextDraft, current::sendTextWithDraft)
                    } catch (error: SectionWriteException) {
                        draft.uncertain = error is SectionWriteException.UnknownOutcome
                        draft.sendProblem = error.messageResource()
                    }
                }
            } finally {
                draft.sending = false
            }
        }
    }

    fun loadOlder(current: ChatConversation) {
        if (pagingBusy) return
        pagingBusy = true
        commandProblem = null
        scope.launch {
            try {
                val result = readWorkspaceSection { current.loadOlder() }
                if (result is SectionRead.Failed) {
                    if (result.problem == SectionProblem.Unavailable) commandProblem = R.string.chat_history_failed
                    else problem = result.problem
                }
            } finally {
                pagingBusy = false
            }
        }
    }

    fun runAction(verifyBeforeRepeating: Boolean = false, block: suspend () -> Unit) {
        if (acting) return
        acting = true
        commandProblem = null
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
    val eligible = remember(data, visibleMessages) {
        data?.rows.orEmpty().filter {
            it.id in visibleMessages && it.read == false && it.delivery == CoreDelivery.CONFIRMED
        }.map { it.id }
    }
    LaunchedEffect(current, resumed, eligible) {
        if (current != null && resumed && eligible.isNotEmpty()) {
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

    fun leave() {
        if (leaving || draft.sending || acting) return
        if (composingAction != null) {
            composingAction = null
            actionText = ""
            actionUncertain = false
            return
        }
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
    if (failure != null && (data == null || failure != SectionProblem.Unavailable)) {
        WorkspaceSectionProblem(
            R.string.workspace_section_chat, failure,
            onRetry = { attempt++ }, onBack = ::leave,
        )
        return
    }
    val unsupported = stringResource(R.string.chat_message_unsupported)
    val locale = LocalConfiguration.current.locales[0]
    val formatter = DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)
        .withLocale(locale).withZone(ZoneId.systemDefault())
    val messages = data?.rows.orEmpty().asReversed().map { row ->
        ChatHistoryRow.Message(
            id = row.id,
            sender = null,
            body = row.displayBody ?: unsupported,
            quotes = row.quotes.map { ChatQuoteUi(it.author, it.excerpt) },
            timeLabel = row.sentAt?.let {
                try {
                    formatter.format(Instant.parse(it))
                } catch (_: DateTimeParseException) {
                    null
                }
            },
            own = row.own,
            reactions = row.reactions.map { ChatReactionUi(it.emoji, it.glyph, it.count, it.isOwn) },
            delivery = when (row.delivery) {
                CoreDelivery.CONFIRMED -> if (row.own) ChatMessageDelivery.Confirmed else null
                CoreDelivery.WAITING, CoreDelivery.SENDING -> ChatMessageDelivery.Sending
                CoreDelivery.FAILED -> ChatMessageDelivery.Failed
                CoreDelivery.UNCERTAIN -> ChatMessageDelivery.Uncertain
            },
        )
    }
    val context = composingAction
    val actionFlags = data?.rows.orEmpty().associate { row ->
        row.id to buildSet {
            if (row.canReply) add(ChatMessageAction.Reply)
            if (row.canReact) add(ChatMessageAction.React)
            if (row.canEdit) add(ChatMessageAction.Edit)
            if (row.canDelete && !row.deletionPending) add(ChatMessageAction.Delete)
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
        }
    }

    fun submitComposer() {
        if (current == null || acting || draft.sending || leaving) return
        val activeAction = composingAction
        if (activeAction == null) {
            send(current)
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
                (if (context == null) !draft.uncertain else
                    !actionUncertain && context.first in actionFlags[context.second.id].orEmpty()),
            composerVisible = context != null || (data?.composerAvailable == true && draft.ready),
        ),
        onBack = ::leave,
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
        onRetry = { attempt++ },
        onLoadEarlier = current?.takeIf { data?.hasOlder == true && !pagingBusy }?.let { { loadOlder(it) } },
        commandProblem = (commandProblem ?: draft.sendProblem)?.let { stringResource(it) },
        onVisibleMessages = { visibleMessages = it },
        actions = if (acting) emptyMap() else actionFlags,
        onMessageAction = ::applyMessageAction,
        composerContext = context?.let { ChatComposeContext(it.first, it.second.displayBody.orEmpty()) },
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
    )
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
