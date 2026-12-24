package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceText

internal sealed interface ProtectedChatViewState {
    data object Loading : ProtectedChatViewState
    data class Closed(val reason: ProtectedChatClosure) : ProtectedChatViewState
    data class Open(
        val messages: List<ChatHistoryRow>,
        val composer: ProtectedComposerAvailability,
        val draft: String,
        val sending: Boolean,
    ) : ProtectedChatViewState
}

internal enum class ProtectedChatClosure(@param:StringRes val label: Int) {
    Paused(R.string.protected_chat_paused),
    AccessLost(R.string.protected_chat_access_lost),
    IdentityUnavailable(R.string.protected_chat_identity_unavailable),
    Unavailable(R.string.protected_chat_unavailable),
}

internal enum class ProtectedComposerAvailability(@param:StringRes val explanation: Int?) {
    Available(null),
    Locked(R.string.protected_chat_locked),
    Unavailable(R.string.protected_chat_send_unavailable),
}

/** У закрытого экрана нет истории или редактора. Открытый экран принимает только данные для показа. */
@Composable
internal fun ProtectedChatScreen(
    title: String,
    state: ProtectedChatViewState,
    onBack: () -> Unit,
    onRetry: (() -> Unit)? = null,
    onOlder: (() -> Unit)? = null,
    onDraftChange: (String) -> Unit = {},
    onSend: () -> Unit = {},
    @StringRes commandProblem: Int? = null,
    canSubmit: Boolean = true,
    onRequestKey: (() -> Unit)? = null,
    @StringRes keyRequestStatus: Int? = null,
) {
    val protectedLabel = stringResource(R.string.protected_chat_label)
    if (state is ProtectedChatViewState.Open) {
        Column(Modifier.fillMaxSize()) {
            ChatConversationScreen(
                state = ChatConversationState(
                    title = title,
                    subtitle = protectedLabel,
                    status = ChatCatalogStatus.Ready,
                    newestFirst = state.messages,
                    draft = state.draft,
                    canSend = canSubmit && !state.sending,
                    composerVisible = state.composer == ProtectedComposerAvailability.Available,
                    protectedMode = true,
                ),
                modifier = Modifier.weight(1f),
                onBack = onBack,
                onDraftChanged = onDraftChange,
                onSend = onSend,
                onRetry = { onRetry?.invoke() },
                onLoadEarlier = onOlder,
                commandProblem = commandProblem?.let { stringResource(it) },
                commandNotice = (keyRequestStatus ?: state.composer.explanation)?.let { stringResource(it) },
            )
            if (state.composer == ProtectedComposerAvailability.Locked && onRequestKey != null) {
                TextButton(
                    onClick = onRequestKey,
                    modifier = Modifier.align(Alignment.CenterHorizontally).testTag("protectedChatRequestKey"),
                ) { Text(stringResource(R.string.protected_chat_request)) }
            }
        }
        return
    }

    BackHandler(onBack = onBack)
    Column(Modifier.fillMaxSize().testTag("protectedChatClosed")) {
        WorkspaceSectionHeader(title, leading = { ChatBackButton(onBack) })
        Box(
            Modifier.weight(1f).fillMaxWidth().padding(horizontal = 24.dp),
            contentAlignment = Alignment.Center,
        ) {
            when (state) {
                ProtectedChatViewState.Loading -> CircularProgressIndicator()
                is ProtectedChatViewState.Closed -> Column(
                    Modifier.verticalScroll(rememberScrollState()),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(protectedLabel, color = WorkspaceText, style = WorkspaceLabel)
                    Text(
                        stringResource(state.reason.label),
                        color = WorkspaceSecondary,
                        style = WorkspaceBody,
                        textAlign = TextAlign.Center,
                    )
                    onRetry?.let { retry ->
                        TextButton(onClick = retry, modifier = Modifier.testTag("protectedChatRetry")) {
                            Text(stringResource(R.string.chat_catalog_retry))
                        }
                    }
                }
                is ProtectedChatViewState.Open -> Unit
            }
        }
    }
}
