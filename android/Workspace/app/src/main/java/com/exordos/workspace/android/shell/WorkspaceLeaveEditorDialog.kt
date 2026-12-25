package com.exordos.workspace.android.shell

import androidx.annotation.StringRes
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import com.exordos.workspace.android.R

/** Запрашивает решение перед закрытием редактора с изменениями или неподтверждённым исходом. */
@Composable
internal fun WorkspaceLeaveEditorDialog(
    uncertain: Boolean,
    onContinueEditing: () -> Unit,
    onLeave: () -> Unit,
    onSave: (() -> Unit)? = null,
    @StringRes description: Int? = null,
) {
    AlertDialog(
        onDismissRequest = onContinueEditing,
        title = { Text(stringResource(if (uncertain) R.string.workspace_leave_unknown_title else R.string.workspace_leave_title)) },
        text = {
            val message = description ?: if (uncertain) R.string.workspace_leave_unknown_description else R.string.workspace_leave_description
            Text(stringResource(message))
        },
        confirmButton = {
            if (onSave != null && !uncertain) {
                TextButton(onClick = onSave, modifier = Modifier.testTag("workspaceLeaveSave")) {
                    Text(stringResource(R.string.workspace_leave_save))
                }
            }
            TextButton(onClick = onLeave, modifier = Modifier.testTag("workspaceLeaveConfirm")) {
                Text(stringResource(if (uncertain) R.string.workspace_leave_close else R.string.workspace_leave_discard))
            }
        },
        dismissButton = {
            TextButton(onClick = onContinueEditing, modifier = Modifier.testTag("workspaceLeaveContinue")) {
                Text(stringResource(R.string.workspace_leave_continue))
            }
        },
    )
}
