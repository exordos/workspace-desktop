package com.exordos.workspace.android.chat

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.readWorkspaceSection
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.ChatPoll
import uniffi.workspace_android.ChatPollVotersPage
import uniffi.workspace_android.ChatPollVoter
import uniffi.workspace_android.SectionWriteException

/** Подтверждённое размещение и вариант из открытой истории. */
data class ChatPollOptionTarget(
    val messageId: String,
    val questionId: String,
    val optionId: String,
    val label: String,
    val selected: Boolean,
)

/** Показывает серверный выбор и доступные действия для каждого варианта. */
@Composable
internal fun ChatPollCard(
    messageId: String,
    poll: ChatPoll,
    onVote: ((ChatPollOptionTarget) -> Unit)?,
    onVoters: ((ChatPollOptionTarget) -> Unit)?,
) {
    Column(Modifier.fillMaxWidth().testTag("chatPoll-$messageId"), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        for (question in poll.questions) {
            Text(question.text, color = WorkspaceText, style = WorkspaceLabel)
            for (choice in question.options) {
                val target = ChatPollOptionTarget(messageId, question.id, choice.id, choice.text, choice.selected)
                val canVote = poll.canVote && onVote != null
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Row(
                        Modifier.weight(1f).heightIn(min = 48.dp).testTag("chatPollVote-${choice.id}")
                            .toggleable(choice.selected, enabled = canVote, role = Role.Checkbox) { onVote?.invoke(target) },
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Checkbox(checked = choice.selected, onCheckedChange = null, enabled = canVote)
                        Text(choice.text, color = WorkspaceText)
                    }
                    if (choice.canInspectVoters && onVoters != null) {
                        TextButton(onClick = { onVoters(target) }, modifier = Modifier.testTag("chatPollVoters-${choice.id}")) {
                            Text(stringResource(R.string.chat_poll_voters_open))
                        }
                    }
                }
            }
        }
    }
}

/** Удерживает один подготовленный опрос в точном рабочем показе и разговоре. */
internal class ChatPollSubmission<Attempt : Any>(private val release: (Attempt) -> Unit) {
    var question by mutableStateOf("")
        private set
    var options by mutableStateOf(listOf("", ""))
        private set
    var problem by mutableStateOf<Int?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    var completed by mutableStateOf(false)
        private set
    private var pending by mutableStateOf<Attempt?>(null)
    private var closed = false

    val retry: Boolean get() = pending != null
    val editable: Boolean get() = !busy && !retry && !closed
    val canSend: Boolean get() = !closed && !busy && question.isNotBlank() && options.all(String::isNotBlank)

    fun changeQuestion(value: String) {
        if (editable) question = value
    }

    fun changeOption(index: Int, value: String) {
        if (editable) options = options.toMutableList().apply { set(index, value) }
    }

    fun addOption() {
        if (editable && options.size < 20) options = options + ""
    }

    fun removeOption(index: Int) {
        if (editable && options.size > 2) options = options.filterIndexed { pos, _ -> pos != index }
    }

    fun submit(
        scope: CoroutineScope,
        prepare: suspend (String, List<String>) -> Attempt,
        send: suspend (Attempt) -> Unit,
    ) {
        if (!canSend) return
        val previous = pending
        val title = question
        val answers = options
        busy = true
        problem = null
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            var acquired: Attempt? = null
            try {
                val prepared = previous ?: run {
                    withContext(NonCancellable) { acquired = prepare(title, answers) }
                    ensureActive()
                    if (closed) return@launch
                    checkNotNull(acquired).also {
                        pending = it
                        acquired = null
                    }
                }
                send(prepared)
                ensureActive()
                if (!closed) {
                    releasePending()
                    question = ""
                    options = listOf("", "")
                    completed = true
                }
            } catch (issue: SectionWriteException) {
                ensureActive()
                if (previous == null && issue !is SectionWriteException.UnknownOutcome &&
                    issue !is SectionWriteException.StaleSession
                ) releasePending()
                problem = issue.messageResource()
            } catch (_: IllegalStateException) {
                ensureActive()
                // При пересоздании экрана старая нативная история могла закрыться во время запроса.
                problem = R.string.workspace_write_unknown
            } finally {
                acquired?.let(release)
                busy = false
            }
        }
    }

    fun consumeCompletion() {
        completed = false
    }

    fun close() {
        closed = true
        releasePending()
    }

    private fun releasePending() {
        val attempt = pending
        pending = null
        attempt?.let(release)
    }
}

/** Редактирует опрос или повторяет текущую подготовленную попытку. */
@Composable
internal fun ChatPollComposer(
    state: ChatPollSubmission<*>,
    onSubmit: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = { if (!state.busy) onDismiss() },
        title = { Text(stringResource(R.string.chat_poll_create)) },
        text = {
            Column(
                Modifier.heightIn(max = 350.dp).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    state.question, state::changeQuestion, enabled = state.editable,
                    modifier = Modifier.fillMaxWidth().testTag("chatPollQuestion"),
                    label = { Text(stringResource(R.string.chat_poll_question)) },
                )
                state.options.forEachIndexed { index, option ->
                    OutlinedTextField(
                        option, { value -> state.changeOption(index, value) },
                        enabled = state.editable, singleLine = true,
                        modifier = Modifier.fillMaxWidth().testTag("chatPollOption-$index"),
                        label = { Text(stringResource(R.string.chat_poll_option, index + 1)) },
                        trailingIcon = if (state.options.size > 2) ({
                            TextButton(
                                onClick = { state.removeOption(index) },
                                enabled = state.editable,
                            ) { Text(stringResource(R.string.chat_poll_remove_option)) }
                        }) else null,
                    )
                }
                TextButton(onClick = state::addOption, enabled = state.editable && state.options.size < 20) {
                    Text(stringResource(R.string.chat_poll_add_option))
                }
                state.problem?.let { Text(stringResource(it)) }
            }
        },
        confirmButton = {
            TextButton(
                enabled = state.canSend,
                modifier = Modifier.testTag("chatPollSend"),
                onClick = onSubmit,
            ) { Text(stringResource(if (state.retry) R.string.chat_catalog_retry else R.string.chat_message_send)) }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, enabled = !state.busy, modifier = Modifier.testTag("chatPollDismiss")) {
                Text(stringResource(R.string.chat_message_cancel))
            }
        },
    )
}

/** Показывает подтверждённые имена текущего входа и продолжает ту же серверную страницу. */
@Composable
internal fun ChatPollVotersDialog(
    target: ChatPollOptionTarget,
    load: suspend (String?) -> ChatPollVotersPage,
    onDismiss: () -> Unit,
) {
    var voters by remember(target) { mutableStateOf(emptyList<ChatPollVoter>()) }
    var next by remember(target) { mutableStateOf<String?>(null) }
    var cursor by remember(target) { mutableStateOf<String?>(null) }
    var attempt by remember(target) { mutableIntStateOf(0) }
    var loading by remember(target) { mutableStateOf(true) }
    var failed by remember(target) { mutableStateOf(false) }
    LaunchedEffect(target, attempt) {
        when (val page = readWorkspaceSection { load(cursor) }) {
            is SectionRead.Data -> {
                voters = (voters + page.value.voters).associateBy { it.id }.values.toList()
                next = page.value.nextPageMarker?.takeUnless { it == cursor }
                failed = false
            }
            is SectionRead.Failed -> {
                failed = true
                if (page.problem != SectionProblem.Unavailable) voters = emptyList()
            }
            SectionRead.Loading -> Unit
        }
        loading = false
    }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(target.label) },
        text = {
            Column(Modifier.heightIn(max = 300.dp).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(when {
                    loading -> R.string.chat_poll_voters_loading
                    failed -> R.string.chat_poll_voters_failed
                    next != null -> R.string.chat_poll_voters_partial
                    else -> R.string.chat_poll_voters_total
                }, voters.size))
                for (voter in voters) {
                    Text(voter.name ?: stringResource(R.string.chat_poll_voter_name_unavailable),
                        Modifier.testTag("chatPollVoter"))
                }
            }
        },
        confirmButton = {
            if (!loading && (failed || next != null)) {
                TextButton(modifier = Modifier.testTag("chatPollVotersNext"), onClick = {
                    loading = true
                    if (!failed) cursor = next
                    attempt++
                }) { Text(stringResource(if (failed) R.string.chat_catalog_retry else R.string.chat_sticker_more)) }
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.chat_message_cancel)) } },
    )
}
