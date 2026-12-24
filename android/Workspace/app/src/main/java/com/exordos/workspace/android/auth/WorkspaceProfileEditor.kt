package com.exordos.workspace.android.auth

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.messageResource
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.OwnIdentity
import uniffi.workspace_android.OwnProfileDetails
import uniffi.workspace_android.OwnProfilePresence
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.SessionSnapshot
import uniffi.workspace_android.WorkspaceProfile

/** Выполняет изменения только от имени активного входа, которому принадлежит экран. */
@Composable
internal fun WorkspaceProfileEditor(
    profile: WorkspaceProfile,
    snapshot: SessionSnapshot,
    details: OwnProfileDetails?,
    onChange: () -> Unit,
) {
    var baseline by remember(profile, snapshot.owner, snapshot.generation) { mutableStateOf<OwnIdentity?>(null) }
    var draft by remember(profile, snapshot.owner, snapshot.generation) { mutableStateOf<OwnIdentity?>(null) }
    val statusDraft = rememberWorkspaceStatusField(profile, snapshot.owner, snapshot.generation, details?.statusText)
    val emojiDraft = rememberWorkspaceStatusField(profile, snapshot.owner, snapshot.generation, details?.statusEmoji)
    var away by remember(details) { mutableStateOf(details?.presence == OwnProfilePresence.IDLE) }
    var busy by remember(profile, snapshot.owner, snapshot.generation) { mutableStateOf(false) }
    var error by remember(profile, snapshot.owner, snapshot.generation) { mutableStateOf<Int?>(null) }
    val scope = rememberCoroutineScope()

    fun runRequest(action: suspend () -> Unit) {
        if (busy) return
        busy = true
        error = null
        scope.launch {
            try {
                action()
            } catch (failure: SectionWriteException) {
                ensureActive()
                error = failure.messageResource()
            } catch (_: SectionReadException) {
                ensureActive()
                error = R.string.workspace_section_unavailable
            } finally {
                busy = false
            }
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (details != null) {
            OutlinedTextField(
                statusDraft.value, { statusDraft.value = it }, Modifier.fillMaxWidth(),
                enabled = !busy, label = { Text(stringResource(R.string.auth_edit_status)) },
            )
            OutlinedTextField(
                emojiDraft.value, { emojiDraft.value = it }, Modifier.fillMaxWidth(),
                enabled = !busy, label = { Text(stringResource(R.string.auth_edit_emoji)) },
                singleLine = true,
            )
            Button(
                enabled = !busy && (statusDraft.changed || emojiDraft.changed),
                onClick = {
                    runRequest {
                        val saved = profile.updateOwnStatus(snapshot.owner, snapshot.generation, statusDraft.value, emojiDraft.value)
                        currentCoroutineContext().ensureActive()
                        statusDraft.acceptSaved(saved.statusText.orEmpty())
                        emojiDraft.acceptSaved(saved.statusEmoji.orEmpty())
                        onChange()
                    }
                },
            ) { Text(stringResource(R.string.auth_save_status)) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Checkbox(checked = away, enabled = !busy, onCheckedChange = { desired ->
                    runRequest {
                        val saved = profile.setOwnAway(snapshot.owner, snapshot.generation, desired)
                        currentCoroutineContext().ensureActive()
                        away = saved.presence == OwnProfilePresence.IDLE
                        onChange()
                    }
                })
                Text(stringResource(R.string.auth_edit_away))
            }
        }
        val fields = draft
        val initial = baseline
        if (fields == null || initial == null) {
            TextButton(enabled = !busy, onClick = {
                runRequest {
                    val identity = profile.loadOwnIdentity(snapshot.owner, snapshot.generation)
                    currentCoroutineContext().ensureActive()
                    baseline = identity
                    draft = identity
                }
            }) { Text(stringResource(R.string.auth_edit_identity)) }
        } else {
            IdentityField(fields.firstName, R.string.auth_first_name, busy) { draft = fields.copy(firstName = it) }
            IdentityField(fields.lastName, R.string.auth_last_name, busy) { draft = fields.copy(lastName = it) }
            IdentityField(fields.phone, R.string.auth_phone, busy) { draft = fields.copy(phone = it) }
            IdentityField(fields.description, R.string.auth_description, busy) { draft = fields.copy(description = it) }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TextButton(enabled = !busy, onClick = { draft = null }) {
                    Text(stringResource(R.string.auth_cancel_edit))
                }
                Button(enabled = !busy && fields != initial, onClick = {
                    runRequest {
                        profile.updateOwnIdentity(snapshot.owner, snapshot.generation, initial, fields)
                        currentCoroutineContext().ensureActive()
                        draft = null
                        onChange()
                    }
                }) { Text(stringResource(R.string.auth_save_identity)) }
            }
        }
        error?.let { Text(stringResource(it)) }
    }
}

@Composable
private fun IdentityField(value: String?, label: Int, busy: Boolean, change: (String) -> Unit) {
    OutlinedTextField(
        value.orEmpty(), change, Modifier.fillMaxWidth(),
        enabled = !busy, label = { Text(stringResource(label)) },
    )
}

/** Хранит значение формы и отдельно последний подтверждённый текст одного поля. */
@Stable
internal class WorkspaceStatusField(confirmed: String) {
    private var baseline by mutableStateOf(confirmed)
    var value by mutableStateOf(confirmed)
    val changed: Boolean get() = value != baseline

    fun updateBaseline(confirmed: String) {
        if (!changed) value = confirmed
        baseline = confirmed
    }

    fun acceptSaved(confirmed: String) {
        baseline = confirmed
        value = confirmed
    }
}

/** Сохраняет правку при обновлении других полей профиля, включая присутствие. */
@Composable
internal fun rememberWorkspaceStatusField(
    profile: Any,
    owner: Any,
    generation: ULong,
    confirmedValue: String?,
): WorkspaceStatusField {
    val confirmed = confirmedValue.orEmpty()
    val field = remember(profile, owner, generation) { WorkspaceStatusField(confirmed) }
    LaunchedEffect(field, confirmed) { field.updateBaseline(confirmed) }
    return field
}
