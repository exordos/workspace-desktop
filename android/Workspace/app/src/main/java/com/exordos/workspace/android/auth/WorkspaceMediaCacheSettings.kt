package com.exordos.workspace.android.auth

import android.text.format.Formatter
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionProblem
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.readWorkspaceSection
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.ProfileMediaCacheEstimate
import uniffi.workspace_android.ProfileMediaCacheResult
import uniffi.workspace_android.SectionWriteException

private sealed interface MediaCacheDialogState {
    data object Checking : MediaCacheDialogState
    data class Estimate(val value: ProfileMediaCacheEstimate) : MediaCacheDialogState
    data object Clearing : MediaCacheDialogState
    data class Done(val value: ProfileMediaCacheResult) : MediaCacheDialogState
    data class Failed(@param:StringRes val message: Int) : MediaCacheDialogState
}

/** Подтверждает очистку скачанных вложений видимого аккаунта и показывает итог движка. */
@Composable
internal fun WorkspaceMediaCacheSettings(
    estimate: suspend () -> ProfileMediaCacheEstimate,
    clear: suspend () -> ProfileMediaCacheResult,
) {
    var visible by remember { mutableStateOf(false) }
    var readAttempt by remember { mutableIntStateOf(0) }
    var state by remember { mutableStateOf<MediaCacheDialogState>(MediaCacheDialogState.Checking) }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    fun size(bytes: ULong): String = Formatter.formatShortFileSize(context, bytes.coerceAtMost(Long.MAX_VALUE.toULong()).toLong())

    TextButton(onClick = {
        state = MediaCacheDialogState.Checking
        visible = true
    }, modifier = Modifier.fillMaxWidth().testTag("profileMediaCacheOpen")) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(stringResource(R.string.profile_media_cache_clear), style = MaterialTheme.typography.titleSmall)
                Text(
                    stringResource(R.string.profile_media_cache_description),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
            Text("›", style = MaterialTheme.typography.titleMedium)
        }
    }
    if (!visible) return

    LaunchedEffect(readAttempt) {
        state = MediaCacheDialogState.Checking
        state = when (val input = readWorkspaceSection(estimate)) {
            SectionRead.Loading -> MediaCacheDialogState.Checking
            is SectionRead.Data -> MediaCacheDialogState.Estimate(input.value)
            is SectionRead.Failed -> MediaCacheDialogState.Failed(
                when (input.problem) {
                    SectionProblem.Stale -> R.string.workspace_section_stale
                    SectionProblem.Denied -> R.string.workspace_section_denied
                    else -> R.string.profile_media_cache_unavailable
                },
            )
        }
    }

    val clearing = state == MediaCacheDialogState.Clearing
    AlertDialog(
        onDismissRequest = { if (state != MediaCacheDialogState.Clearing) visible = false },
        title = { Text(stringResource(R.string.profile_media_cache_clear)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                when (val dialog = state) {
                    MediaCacheDialogState.Checking, MediaCacheDialogState.Clearing ->
                        CircularProgressIndicator(Modifier.testTag("profileMediaCacheBusy"))
                    is MediaCacheDialogState.Estimate -> {
                        Text(
                            stringResource(R.string.profile_media_cache_cached, size(dialog.value.selectedBytes)),
                            Modifier.testTag("profileMediaCacheEstimate"),
                        )
                        if (dialog.value.selectedBytes > 0uL) Text(stringResource(R.string.profile_media_cache_redownload))
                        if (dialog.value.pendingBytes > 0uL) Text(
                            stringResource(R.string.profile_media_cache_pending, size(dialog.value.pendingBytes)),
                            Modifier.testTag("profileMediaCachePending"),
                        )
                    }
                    is MediaCacheDialogState.Done -> {
                        Text(
                            stringResource(R.string.profile_media_cache_freed, size(dialog.value.freedBytes)),
                            Modifier.testTag("profileMediaCacheResult"),
                        )
                        if (dialog.value.pendingBytes > 0uL) Text(
                            stringResource(R.string.profile_media_cache_pending, size(dialog.value.pendingBytes)),
                            Modifier.testTag("profileMediaCachePending"),
                        )
                    }
                    is MediaCacheDialogState.Failed -> Text(stringResource(dialog.message))
                }
            }
        },
        confirmButton = {
            when (val dialog = state) {
                is MediaCacheDialogState.Estimate -> if (dialog.value.selectedBytes > 0uL) {
                    TextButton(onClick = {
                        if (state !is MediaCacheDialogState.Estimate) return@TextButton
                        state = MediaCacheDialogState.Clearing
                        scope.launch {
                            try {
                                val result = clear()
                                ensureActive()
                                state = MediaCacheDialogState.Done(result)
                            } catch (issue: SectionWriteException) {
                                ensureActive()
                                state = MediaCacheDialogState.Failed(issue.messageResource())
                            }
                        }
                    }, modifier = Modifier.testTag("profileMediaCacheConfirm")) {
                        Text(stringResource(R.string.profile_media_cache_clear))
                    }
                } else {
                    TextButton(onClick = { visible = false }) { Text(stringResource(R.string.profile_media_cache_close)) }
                }
                is MediaCacheDialogState.Failed -> TextButton(onClick = { readAttempt++ }) {
                    Text(stringResource(R.string.profile_media_cache_retry))
                }
                is MediaCacheDialogState.Done -> TextButton(onClick = { visible = false }) {
                    Text(stringResource(R.string.profile_media_cache_close))
                }
                MediaCacheDialogState.Checking, MediaCacheDialogState.Clearing -> Unit
            }
        },
        dismissButton = if (!clearing && state !is MediaCacheDialogState.Done) {
            {
                TextButton(
                    onClick = { if (state != MediaCacheDialogState.Clearing) visible = false },
                    modifier = Modifier.testTag("profileMediaCacheCancel"),
                ) { Text(stringResource(R.string.profile_media_cache_cancel)) }
            }
        } else null,
    )
}
