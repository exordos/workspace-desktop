package com.exordos.workspace.android.chat

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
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
import com.exordos.workspace.android.shell.messageResource
import kotlinx.coroutines.ensureActive
import uniffi.workspace_android.ChatTopicAction
import uniffi.workspace_android.ChatTopicNotification
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile

enum class ChatTopicMenuAction { Rename, ToggleDone, Notifications, MarkRead }

/** Подтверждает явную команду темы и не повторяет запись после неопределённого ответа. */
@Composable
internal fun ConnectedChatTopicCommand(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    streamId: String,
    row: ChatTopicRow,
    request: ChatTopicMenuAction,
    onClose: () -> Unit,
) {
    key(profile, owner, generation, streamId, row.id, request) {
        var title by remember { mutableStateOf(row.topic) }
        var mode by remember { mutableStateOf(row.notificationMode.toTopicNotification()) }
        var failure by remember { mutableStateOf<Int?>(null) }
        var command by remember {
            mutableStateOf<ChatTopicAction?>(when (request) {
                ChatTopicMenuAction.ToggleDone -> ChatTopicAction.SetDone(!row.done)
                ChatTopicMenuAction.MarkRead -> ChatTopicAction.MarkRead
                ChatTopicMenuAction.Rename, ChatTopicMenuAction.Notifications -> null
            })
        }
        LaunchedEffect(command) {
            val action = command ?: return@LaunchedEffect
            try {
                profile.updateChatTopic(owner, generation, streamId, row.id, action)
                ensureActive()
                onClose()
            } catch (issue: SectionWriteException) {
                ensureActive()
                failure = issue.messageResource()
            }
        }
        val error = failure
        val writing = command != null && error == null
        val label = when (request) {
            ChatTopicMenuAction.Rename -> R.string.chat_topic_rename
            ChatTopicMenuAction.ToggleDone -> if (row.done) R.string.chat_topic_restore else R.string.chat_topic_complete
            ChatTopicMenuAction.Notifications -> R.string.chat_topic_notifications
            ChatTopicMenuAction.MarkRead -> R.string.chat_topic_mark_read
        }
        AlertDialog(
            onDismissRequest = { if (!writing) onClose() },
            title = { Text(stringResource(label)) },
            text = {
                when {
                    error != null -> Text(stringResource(error))
                    writing -> Text(stringResource(R.string.chat_topic_saving))
                    request == ChatTopicMenuAction.Rename -> OutlinedTextField(
                        title, { title = it }, modifier = Modifier.fillMaxWidth().testTag("chatTopicName"),
                        label = { Text(stringResource(R.string.chat_topic_name)) }, singleLine = true,
                    )
                    request == ChatTopicMenuAction.Notifications -> Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        for (choice in ChatTopicNotification.entries) {
                            Row(
                                Modifier.fillMaxWidth().selectable(mode == choice, role = Role.RadioButton) { mode = choice },
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                RadioButton(mode == choice, onClick = null)
                                Text(stringResource(choice.titleResource()))
                            }
                        }
                    }
                }
            },
            confirmButton = {
                if (error != null) TextButton(onClick = onClose) { Text(stringResource(R.string.chat_topic_close)) }
                else if (!writing) {
                    TextButton(
                        enabled = request != ChatTopicMenuAction.Rename || (title.isNotBlank() && title.trim() != row.topic),
                        modifier = Modifier.testTag("chatTopicSave"),
                        onClick = {
                            command = when (request) {
                                ChatTopicMenuAction.Rename -> ChatTopicAction.Rename(title.trim())
                                ChatTopicMenuAction.Notifications -> ChatTopicAction.Notifications(mode)
                                ChatTopicMenuAction.ToggleDone, ChatTopicMenuAction.MarkRead -> command
                            }
                        },
                    ) { Text(stringResource(R.string.chat_topic_save)) }
                }
            },
            dismissButton = {
                if (!writing && error == null) TextButton(onClick = onClose) { Text(stringResource(R.string.chat_message_cancel)) }
            },
        )
    }
}

private fun String?.toTopicNotification(): ChatTopicNotification = when (this) {
    "mute" -> ChatTopicNotification.MUTE
    "unmute" -> ChatTopicNotification.UNMUTE
    "follow" -> ChatTopicNotification.FOLLOW
    else -> ChatTopicNotification.DEFAULT
}

private fun ChatTopicNotification.titleResource(): Int = when (this) {
    ChatTopicNotification.DEFAULT -> R.string.chat_topic_notification_inherited
    ChatTopicNotification.MUTE -> R.string.chat_topic_notification_muted
    ChatTopicNotification.UNMUTE -> R.string.chat_topic_notification_enabled
    ChatTopicNotification.FOLLOW -> R.string.chat_topic_notification_followed
}
