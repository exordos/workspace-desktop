package com.exordos.workspace.android.chat

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.view.WindowManager
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.messageResource
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.ChatMessageDelivery as CoreDelivery
import uniffi.workspace_android.ProtectedChatActivation
import uniffi.workspace_android.ProtectedChatAvailability
import uniffi.workspace_android.ProtectedChatConversation
import uniffi.workspace_android.ProtectedChatSendException
import uniffi.workspace_android.ProtectedChatSnapshot
import uniffi.workspace_android.ProtectedComposerState
import uniffi.workspace_android.ProtectedMessageState
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException

/** Удерживает закрытый маршрут Android отдельно от редактора обычной истории. */
@Composable
internal fun ConnectedProtectedChat(
    session: WorkspaceEditingSession,
    streamId: String,
    topicId: String?,
    title: String,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    val window = context.findWorkspaceActivity()?.window
    DisposableEffect(window) {
        val flag = WindowManager.LayoutParams.FLAG_SECURE
        val alreadySet = window != null && window.attributes.flags and flag != 0
        if (!alreadySet) window?.addFlags(flag)
        onDispose { if (!alreadySet) window?.clearFlags(flag) }
    }

    val owner = LocalLifecycleOwner.current
    val lifecycle by owner.lifecycle.currentStateFlow.collectAsState()
    var foregroundEpoch by remember(owner) { mutableIntStateOf(0) }
    DisposableEffect(owner) {
        var wasResumed = owner.lifecycle.currentState == Lifecycle.State.RESUMED
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE) wasResumed = false
            if (event == Lifecycle.Event.ON_RESUME && !wasResumed) {
                wasResumed = true
                foregroundEpoch++
            }
        }
        owner.lifecycle.addObserver(observer)
        onDispose { owner.lifecycle.removeObserver(observer) }
    }
    if (window == null || !session.active) {
        ProtectedChatScreen(title, ProtectedChatViewState.Closed(ProtectedChatClosure.Unavailable), onBack)
    } else if (lifecycle != Lifecycle.State.RESUMED) {
        ProtectedChatScreen(title, ProtectedChatViewState.Closed(ProtectedChatClosure.Paused), onBack)
    } else {
        var visit by remember(session, streamId, topicId) { mutableIntStateOf(0) }
        key(session.presentationKey, streamId, topicId, visit, foregroundEpoch) {
            ForegroundProtectedChat(session, streamId, topicId, title, onBack, onRetry = { visit++ })
        }
    }
}

@Composable
private fun ForegroundProtectedChat(
    session: WorkspaceEditingSession,
    streamId: String,
    topicId: String?,
    title: String,
    onBack: () -> Unit,
    onRetry: () -> Unit,
) {
    var activation by remember { mutableStateOf<ProtectedChatActivation?>(null) }
    var conversation by remember { mutableStateOf<ProtectedChatConversation?>(null) }
    var snapshot by remember { mutableStateOf<ProtectedChatSnapshot?>(null) }
    var closed by remember { mutableStateOf<ProtectedChatClosure?>(null) }
    var draft by remember { mutableStateOf("") }
    var sending by remember { mutableStateOf(false) }
    var uncertain by remember { mutableStateOf(false) }
    var loadingOlder by remember { mutableStateOf(false) }
    var commandProblem by remember { mutableStateOf<Int?>(null) }
    var awaitingKeySnapshot by remember { mutableStateOf(false) }
    var requestingKey by remember { mutableStateOf(false) }
    var requestedKey by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun hideHistory(reason: ProtectedChatClosure) {
        snapshot = null
        draft = ""
        commandProblem = null
        closed = reason
        conversation?.stop()
    }

    val exposure = remember {
        ProtectedChatExposure {
            hideHistory(ProtectedChatClosure.Paused)
            activation?.stop()
        }
    }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle, exposure) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE || event == Lifecycle.Event.ON_DESTROY) exposure.stop()
        }
        lifecycle.addObserver(observer)
        if (lifecycle.currentState != Lifecycle.State.RESUMED) exposure.stop()
        onDispose {
            lifecycle.removeObserver(observer)
            exposure.stop()
        }
    }
    fun leave() {
        exposure.stop()
        onBack()
    }
    LaunchedEffect(Unit) {
        var opened: ProtectedChatConversation? = null
        var permission: ProtectedChatActivation? = null
        try {
            if (!exposure.active || !session.active) return@LaunchedEffect
            when (session.profile.protectedChatAvailability()) {
                ProtectedChatAvailability.AVAILABLE -> Unit
                ProtectedChatAvailability.IDENTITY_UNAVAILABLE -> {
                    hideHistory(ProtectedChatClosure.IdentityUnavailable)
                    return@LaunchedEffect
                }
                ProtectedChatAvailability.NOT_CONFIGURED -> {
                    hideHistory(ProtectedChatClosure.Unavailable)
                    return@LaunchedEffect
                }
            }
            val current = session.profile.activateProtectedChat(session.owner, session.generation)
            permission = current
            activation = current
            withContext(NonCancellable) {
                opened = current.openProtectedChatConversation(streamId, topicId)
            }
            ensureActive()
            if (!exposure.active || !session.active) return@LaunchedEffect
            val reader = checkNotNull(opened)
            conversation = reader
            while (true) {
                val next = reader.next()
                ensureActive()
                if (!exposure.active) break
                if (next == null || !session.active) {
                    if (closed == null) hideHistory(ProtectedChatClosure.AccessLost)
                    break
                }
                if (next.composer != ProtectedComposerState.AVAILABLE) draft = ""
                if (next.composer == ProtectedComposerState.AVAILABLE) requestedKey = false
                snapshot = next
                awaitingKeySnapshot = false
            }
        } catch (issue: SectionReadException) {
            ensureActive()
            if (exposure.active) hideHistory(issue.closure())
        } finally {
            conversation = null
            activation = null
            opened?.stop()
            opened?.close()
            permission?.stop()
            permission?.close()
        }
    }

    val current = conversation
    val data = snapshot
    val failure = closed
    if (failure != null || data == null || current == null) {
        ProtectedChatScreen(
            title,
            failure?.let { ProtectedChatViewState.Closed(it) } ?: ProtectedChatViewState.Loading,
            ::leave,
            onRetry = onRetry.takeIf { failure != null },
        )
        return
    }

    val lockedText = stringResource(R.string.protected_chat_message_locked)
    val unavailableText = stringResource(R.string.protected_chat_message_unavailable)
    val locale = LocalConfiguration.current.locales[0]
    val label = remember(locale) {
        DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale).withZone(ZoneId.systemDefault())
    }
    val rows = remember(data, label, lockedText, unavailableText) {
        data.rows.asReversed().map { row ->
            val body = protectedMessageText(row.state, row.body, lockedText, unavailableText)
            ChatHistoryRow.Message(
                row.id, null, body,
                row.sentAt?.let { runCatching { label.format(Instant.parse(it)) }.getOrNull() },
                row.own,
                delivery = when (row.delivery) {
                    CoreDelivery.CONFIRMED -> if (row.own) ChatMessageDelivery.Confirmed else null
                    CoreDelivery.WAITING, CoreDelivery.SENDING -> ChatMessageDelivery.Sending
                    CoreDelivery.UNCERTAIN -> ChatMessageDelivery.Uncertain
                    CoreDelivery.FAILED -> ChatMessageDelivery.Failed
                },
            )
        }
    }
    val composer = when (if (awaitingKeySnapshot) ProtectedComposerState.LOCKED else data.composer) {
        ProtectedComposerState.AVAILABLE -> ProtectedComposerAvailability.Available
        ProtectedComposerState.LOCKED -> ProtectedComposerAvailability.Locked
        ProtectedComposerState.UNAVAILABLE -> ProtectedComposerAvailability.Unavailable
    }
    val canEdit = composer == ProtectedComposerAvailability.Available && !sending && !uncertain
    ProtectedChatScreen(
        title,
        ProtectedChatViewState.Open(rows, composer, draft, sending),
        ::leave,
        onOlder = if (data.hasOlder && !loadingOlder) {
            {
                if (exposure.active && !loadingOlder && session.active) {
                    loadingOlder = true
                    scope.launch {
                        try {
                            if (!exposure.active || !session.active) return@launch
                            current.loadOlder()
                        } catch (issue: SectionReadException) {
                            ensureActive()
                            if (!exposure.active) return@launch
                            if (issue.closure() == ProtectedChatClosure.AccessLost) hideHistory(ProtectedChatClosure.AccessLost)
                            else commandProblem = R.string.chat_history_failed
                        } finally {
                            loadingOlder = false
                        }
                    }
                }
            }
        } else null,
        onDraftChange = {
            if (canEdit && exposure.active) {
                draft = it
                commandProblem = null
            }
        },
        onSend = {
            if (canEdit && exposure.active && !sending && !uncertain && session.active && draft.isNotBlank()) {
                val text = draft
                sending = true
                scope.launch {
                    try {
                        if (!exposure.active || !session.active) return@launch
                        current.sendText(text)
                        ensureActive()
                        if (exposure.active) draft = ""
                    } catch (issue: ProtectedChatSendException) {
                        ensureActive()
                        if (!exposure.active) return@launch
                        when (issue.disposition()) {
                            ProtectedSendDisposition.NeedsKey -> {
                                draft = ""
                                requestedKey = false
                                commandProblem = null
                                awaitingKeySnapshot = snapshot?.composer != ProtectedComposerState.LOCKED
                            }
                            ProtectedSendDisposition.AccessLost -> hideHistory(ProtectedChatClosure.AccessLost)
                            ProtectedSendDisposition.Failure -> {
                                uncertain = issue is ProtectedChatSendException.UnknownOutcome
                                commandProblem = issue.hint()
                            }
                        }
                    } finally {
                        sending = false
                    }
                }
            }
        },
        commandProblem = commandProblem,
        canSubmit = canEdit,
        onRequestKey = if (composer == ProtectedComposerAvailability.Locked && !requestingKey && !requestedKey) {
            {
                if (exposure.active && !requestingKey && !requestedKey && session.active) {
                    commandProblem = null
                    requestingKey = true
                    scope.launch {
                        try {
                            if (!exposure.active || !session.active) return@launch
                            current.requestCurrentKey()
                            ensureActive()
                            if (exposure.active) requestedKey = snapshot?.composer == ProtectedComposerState.LOCKED
                        } catch (issue: SectionWriteException) {
                            ensureActive()
                            if (!exposure.active) return@launch
                            if (issue is SectionWriteException.StaleSession) hideHistory(ProtectedChatClosure.AccessLost)
                            else commandProblem = issue.messageResource()
                        } finally {
                            requestingKey = false
                        }
                    }
                }
            }
        } else null,
        keyRequestStatus = when {
            composer != ProtectedComposerAvailability.Locked -> null
            requestingKey -> R.string.protected_chat_requesting
            requestedKey -> R.string.protected_chat_request_waiting
            else -> null
        },
    )
}

internal enum class ProtectedSendDisposition { NeedsKey, AccessLost, Failure }

/** Смена текущего ключа ограничивает ввод, сохраняя разрешённые сообщения старых ключей. */
internal fun ProtectedChatSendException.disposition(): ProtectedSendDisposition = when (this) {
    is ProtectedChatSendException.MissingCurrentKey -> ProtectedSendDisposition.NeedsKey
    is ProtectedChatSendException.StaleSession, is ProtectedChatSendException.Denied -> ProtectedSendDisposition.AccessLost
    else -> ProtectedSendDisposition.Failure
}

private fun ProtectedChatSendException.hint(): Int = when (this) {
    is ProtectedChatSendException.InvalidInput -> R.string.workspace_write_invalid
    is ProtectedChatSendException.Conflict -> R.string.workspace_write_conflict
    is ProtectedChatSendException.UnknownOutcome -> R.string.workspace_write_unknown
    else -> R.string.workspace_section_unavailable
}

/** Закрывает право UI до синхронного отзыва нативного разрешения. */
internal class ProtectedChatExposure(private val revoke: () -> Unit) {
    var active = true
        private set

    fun stop() {
        if (!active) return
        active = false
        revoke()
    }
}

/** Недоступная строка использует локальную подпись даже при ошибочном заполнении тела. */
internal fun protectedMessageText(
    state: ProtectedMessageState,
    body: String?,
    locked: String,
    unavailable: String,
): String = when (state) {
    ProtectedMessageState.VISIBLE -> body ?: unavailable
    ProtectedMessageState.LOCKED -> locked
    ProtectedMessageState.UNAVAILABLE -> unavailable
}

private fun SectionReadException.closure(): ProtectedChatClosure = when (this) {
    is SectionReadException.StaleSession, is SectionReadException.Denied, is SectionReadException.NotFound ->
        ProtectedChatClosure.AccessLost
    is SectionReadException.InvalidInput, is SectionReadException.Unavailable -> ProtectedChatClosure.Unavailable
}

private tailrec fun Context.findWorkspaceActivity(): Activity? = when (this) {
    is Activity -> this
    is ContextWrapper -> if (baseContext === this) null else baseContext.findWorkspaceActivity()
    else -> null
}
