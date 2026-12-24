package com.exordos.workspace.android.auth

import android.content.ContentResolver
import android.net.Uri
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.copyWorkspaceInput
import com.exordos.workspace.android.shell.decodeWorkspaceAvatar
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import com.exordos.workspace.android.shell.rememberWorkspaceDocumentPicker
import java.io.ByteArrayOutputStream
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.validateOwnAvatarPhoto

private const val MAX_AVATAR_BYTES = 25 * 1024 * 1024

private data class WorkspaceAvatarSelection(val bytes: ByteArray, val preview: ImageBitmap)

/** Держит выбранное фото в памяти показа. Запись начинается по явному подтверждению. */
@Composable
internal fun WorkspaceOwnAvatarEditor(
    session: WorkspaceEditingSession,
    confirmedPhoto: Boolean,
) {
    val mutation = session.ownAvatar
    val resolver = LocalContext.current.contentResolver
    val scope = rememberCoroutineScope()
    var pending by remember { mutableStateOf<WorkspaceAvatarSelection?>(null) }
    var confirmRemove by remember { mutableStateOf(false) }
    var picking by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf<Int?>(null) }
    val editable = session.active && !busy && !picking && !mutation.busy && !mutation.needsVerification
    val choose = rememberWorkspaceDocumentPicker(
        mimeTypes = arrayOf("image/png", "image/jpeg", "image/gif", "image/webp"),
    ) { uri ->
        if (picking) {
            picking = false
            if (uri != null && !busy && session.active && !mutation.busy && !mutation.needsVerification) {
                busy = true
                scope.launch {
                    try {
                        val bytes = readAvatarPhoto(resolver, uri)
                        val preview = prepareOwnAvatarPreview(bytes) ?: throw IOException()
                        ensureActive()
                        pending = WorkspaceAvatarSelection(bytes, preview)
                    } catch (_: IOException) {
                        ensureActive()
                        failure = R.string.auth_avatar_file_failed
                    } catch (_: SecurityException) {
                        ensureActive()
                        failure = R.string.auth_avatar_file_failed
                    } catch (_: SectionWriteException.InvalidInput) {
                        ensureActive()
                        failure = R.string.auth_avatar_file_failed
                    } finally {
                        busy = false
                    }
                }
            }
        }
    }

    suspend fun readPhoto(): ByteArray? = session.profile.refreshOwnAvatar(session.owner, session.generation)

    fun apply(photo: ByteArray?) {
        if (!editable) return
        pending = null
        confirmRemove = false
        failure = null
        mutation.apply(
            session.scope,
            write = { session.profile.updateOwnAvatar(session.owner, session.generation, photo) },
            read = ::readPhoto,
        )
    }

    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        TextButton(
            enabled = editable,
            onClick = {
                if (editable) {
                    failure = null
                    picking = true
                    if (!choose()) {
                        picking = false
                        failure = R.string.auth_avatar_picker_failed
                    }
                }
            },
            modifier = Modifier.testTag("authChooseAvatar"),
        ) { Text(stringResource(R.string.auth_avatar_choose)) }
        if (confirmedPhoto) TextButton(
            enabled = editable,
            onClick = { confirmRemove = true },
            modifier = Modifier.testTag("authRemoveAvatar"),
        ) { Text(stringResource(R.string.auth_avatar_remove)) }
        (failure ?: mutation.writeError)?.let { Text(stringResource(it), color = MaterialTheme.colorScheme.error) }
        if (mutation.needsVerification && !mutation.busy) {
            Text(stringResource(R.string.auth_avatar_verify_failed), color = MaterialTheme.colorScheme.error)
            TextButton(
                enabled = session.active,
                onClick = { if (session.active) mutation.retry(session.scope, ::readPhoto) },
                modifier = Modifier.testTag("authVerifyAvatar"),
            ) { Text(stringResource(R.string.auth_avatar_verify_retry)) }
        }
    }

    val selection = pending
    if (selection != null || confirmRemove) {
        val close = { pending = null; confirmRemove = false }
        AlertDialog(
            onDismissRequest = close,
            title = {
                Text(stringResource(if (confirmRemove) R.string.auth_avatar_remove_confirm else R.string.auth_avatar_choose))
            },
            text = if (selection != null) {
                {
                    Image(
                        selection.preview,
                        contentDescription = stringResource(R.string.auth_avatar_preview),
                        modifier = Modifier.size(80.dp).clip(CircleShape),
                        contentScale = ContentScale.Crop,
                    )
                }
            } else null,
            confirmButton = {
                TextButton(onClick = { apply(selection?.bytes) }, modifier = Modifier.testTag("authConfirmAvatar")) {
                    Text(stringResource(if (confirmRemove) R.string.auth_avatar_remove else R.string.auth_avatar_save))
                }
            },
            dismissButton = {
                TextButton(onClick = close) { Text(stringResource(R.string.auth_cancel_edit)) }
            },
        )
    }
}

/** Проверяет формат тем же правилом Core, которое защищает команду загрузки профиля. */
internal suspend fun prepareOwnAvatarPreview(bytes: ByteArray): ImageBitmap? {
    withContext(Dispatchers.Default) { validateOwnAvatarPhoto(bytes) }
    return decodeWorkspaceAvatar(bytes)
}

private suspend fun readAvatarPhoto(resolver: ContentResolver, uri: Uri): ByteArray =
    withContext(Dispatchers.IO) {
        val input = resolver.openInputStream(uri) ?: throw IOException()
        val output = ByteArrayOutputStream()
        input.use {
            copyWorkspaceInput(it) { chunk ->
                if (output.size() + chunk.size > MAX_AVATAR_BYTES) throw IOException()
                output.write(chunk)
            }
        }
        output.toByteArray()
    }
