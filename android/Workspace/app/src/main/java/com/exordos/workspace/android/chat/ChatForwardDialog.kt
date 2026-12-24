package com.exordos.workspace.android.chat

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import uniffi.workspace_android.chatCatalogMatches

internal data class ChatForwardTarget(
    val streamId: String,
    val topicId: String?,
    val title: String,
    val channel: String?,
)

/** Даёт выбрать один доступный адресат и отдельно подтвердить отправку. */
@Composable
internal fun ChatForwardDialog(
    targets: List<ChatForwardTarget>,
    onDismiss: () -> Unit,
    onConfirm: (ChatForwardTarget) -> Unit,
) {
    var query by remember { mutableStateOf("") }
    var selection by remember { mutableStateOf<Pair<String, String?>?>(null) }
    val target = targets.firstOrNull { (it.streamId to it.topicId) == selection }
    LaunchedEffect(selection, target) {
        if (selection != null && target == null) selection = null
    }
    val filtered = remember(query, targets) {
        targets.filter { chatCatalogMatches(query, it.title) ||
            it.channel?.let { channel -> chatCatalogMatches(query, channel) } == true }
    }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.chat_message_forward)) },
        text = {
            Column {
                if (target != null) {
                    Text(stringResource(R.string.chat_forward_confirm_target, target.label()))
                } else {
                    OutlinedTextField(
                        value = query,
                        onValueChange = { query = it },
                        singleLine = true,
                        label = { Text(stringResource(R.string.chat_forward_search)) },
                        modifier = Modifier.fillMaxWidth().testTag("chatForwardSearch"),
                    )
                    if (filtered.isEmpty()) Text(stringResource(R.string.chat_forward_empty))
                    LazyColumn(Modifier.heightIn(max = 280.dp)) {
                        items(filtered, key = { "${it.streamId}:${it.topicId}" }) { item ->
                            TextButton(
                                onClick = { selection = item.streamId to item.topicId },
                                modifier = Modifier.fillMaxWidth().testTag("chatForwardTarget-${item.topicId ?: item.streamId}"),
                            ) { Text(item.label()) }
                        }
                    }
                }
            }
        },
        confirmButton = {
            if (target != null) {
                TextButton(onClick = { onConfirm(target) }, modifier = Modifier.testTag("chatConfirmForward")) {
                    Text(stringResource(R.string.chat_message_forward))
                }
            }
        },
        dismissButton = {
            TextButton(onClick = if (target == null) onDismiss else ({ selection = null })) {
                Text(stringResource(if (target == null) R.string.chat_message_cancel else R.string.chat_forward_change_target))
            }
        },
    )
}

private fun ChatForwardTarget.label() = channel?.let { "$it · $title" } ?: title
