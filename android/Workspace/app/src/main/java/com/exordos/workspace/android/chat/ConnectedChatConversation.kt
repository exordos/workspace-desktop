package com.exordos.workspace.android.chat

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.readWorkspaceSection
import com.exordos.workspace.android.shell.toProblem
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import java.time.format.FormatStyle
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import uniffi.workspace_android.ChatConversation
import uniffi.workspace_android.ChatConversationSnapshot
import uniffi.workspace_android.ChatMessageDelivery as CoreDelivery
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile

/** Привязывает чтение и устойчивую исходящую очередь к нативной истории одного маршрута. */
@Composable
internal fun ConnectedChatConversation(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    streamId: String,
    topicId: String?,
    title: String,
    subtitle: String?,
    onBack: () -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    var handle by remember { mutableStateOf<ChatConversation?>(null) }
    var snapshot by remember { mutableStateOf<ChatConversationSnapshot?>(null) }
    var problem by remember { mutableStateOf<SectionProblem?>(null) }
    var draft by remember { mutableStateOf("") }
    var sendBusy by remember { mutableStateOf(false) }
    var pagingBusy by remember { mutableStateOf(false) }
    var commandProblem by remember { mutableStateOf<Int?>(null) }
    var uncertain by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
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
            acquired?.let {
                it.stop()
                it.close()
            }
        }
    }

    fun send(current: ChatConversation) {
        if (sendBusy || uncertain || draft.isBlank()) return
        val text = draft
        sendBusy = true
        commandProblem = null
        scope.launch {
            try {
                current.sendText(text)
                ensureActive()
                if (draft == text) draft = ""
            } catch (error: SectionWriteException) {
                ensureActive()
                uncertain = error is SectionWriteException.UnknownOutcome
                commandProblem = error.messageResource()
            } finally {
                sendBusy = false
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

    val current = handle
    val failure = problem
    val data = snapshot
    if (failure != null && (data == null || failure != SectionProblem.Unavailable)) {
        WorkspaceSectionProblem(
            R.string.workspace_section_chat, failure,
            onRetry = { attempt++ }, onBack = onBack,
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
            body = row.body ?: unsupported,
            timeLabel = row.sentAt?.let {
                try {
                    formatter.format(Instant.parse(it))
                } catch (_: DateTimeParseException) {
                    null
                }
            },
            own = row.own,
            delivery = when (row.delivery) {
                CoreDelivery.CONFIRMED -> if (row.own) ChatMessageDelivery.Confirmed else null
                CoreDelivery.WAITING, CoreDelivery.SENDING -> ChatMessageDelivery.Sending
                CoreDelivery.FAILED -> ChatMessageDelivery.Failed
                CoreDelivery.UNCERTAIN -> ChatMessageDelivery.Uncertain
            },
        )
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
            draft = draft,
            canSend = current != null && !sendBusy && !uncertain,
            composerVisible = data?.composerAvailable == true,
        ),
        onBack = onBack,
        onDraftChanged = {
            draft = it
            if (!uncertain) commandProblem = null
        },
        onSend = { current?.let(::send) },
        onRetry = { attempt++ },
        onLoadEarlier = current?.takeIf { data?.hasOlder == true && !pagingBusy }?.let { { loadOlder(it) } },
        commandProblem = commandProblem?.let { stringResource(it) },
    )
}
