package com.exordos.workspace.android.shell

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.exordos.workspace.android.R
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.AttachmentException
import uniffi.workspace_android.WorkspaceAttachmentInfo
import uniffi.workspace_android.WorkspaceAttachmentPreview

/** Удерживает право показа отдельно от чтения байтов. */
internal interface WorkspacePreviewAccess {
    fun info(): WorkspaceAttachmentInfo
    fun readChunk(limit: UInt): ByteArray
    fun releaseBytes()
    suspend fun awaitInvalidated()
    fun stop()
    fun close()
}

internal class CoreWorkspacePreview(private val handle: WorkspaceAttachmentPreview) : WorkspacePreviewAccess {
    override fun info() = handle.info()
    override fun readChunk(limit: UInt) = handle.readChunk(limit)
    override fun releaseBytes() = handle.releaseBytes()
    override suspend fun awaitInvalidated() = handle.awaitInvalidated()
    override fun stop() = handle.stop()
    override fun close() = handle.close()
}

/** Открывает только вложение, запрошенное пользователем в живом маршруте. */
@Composable
internal fun ConnectedWorkspaceAttachmentPreview(
    file: WorkspaceAttachmentInfo,
    isCurrent: () -> Boolean,
    open: suspend () -> WorkspacePreviewAccess,
    onClose: () -> Unit,
) {
    val current by rememberUpdatedState(isCurrent)
    val close by rememberUpdatedState(onClose)
    val acquire by rememberUpdatedState(open)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var access by remember(file.id) { mutableStateOf<WorkspacePreviewAccess?>(null) }
    var body by remember(file.id) { mutableStateOf<WorkspacePreviewBody?>(null) }
    var failure by remember(file.id) { mutableStateOf<Int?>(null) }
    var closed by remember(file.id) { mutableStateOf(false) }
    val request = remember(file.id) { WorkspacePreviewRequest() }

    fun dismiss() {
        closed = true
        body = null
        access?.stop()
        request.job?.cancel()
        close()
    }

    DisposableEffect(lifecycle, file.id) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_STOP) dismiss()
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            body = null
            access?.stop()
            request.job?.cancel()
        }
    }
    LaunchedEffect(file.id, closed) {
        if (closed || !current()) return@LaunchedEffect
        val opening = currentCoroutineContext().job
        request.job = opening
        var acquired: WorkspacePreviewAccess? = null
        try {
            // UniFFI освобождает отменённый Rust future. После передачи Kotlin сразу принимает
            // владение в том же контексте, до первой следующей точки отмены.
            val handle = acquire().also { acquired = it }
            ensureActive()
            if (closed || !current()) return@LaunchedEffect
            access = handle
            coroutineScope {
                val watcher = launch(start = CoroutineStart.UNDISPATCHED) {
                    handle.awaitInvalidated()
                    dismiss()
                }
                try {
                    val decoded = withContext(Dispatchers.IO) {
                        try {
                            val info = handle.info()
                            if (info.id != file.id) throw WorkspaceUnsupportedPreview()
                            readWorkspacePreviewBody(info, handle::readChunk)
                        } finally {
                            handle.releaseBytes()
                        }
                    }
                    ensureActive()
                    if (closed || !current()) return@coroutineScope
                    handle.info()
                    body = decoded
                    watcher.join()
                } finally {
                    watcher.cancel()
                }
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: AttachmentException.StaleSession) {
            dismiss()
        } catch (_: AttachmentException.TooLarge) {
            if (!closed && current()) failure = R.string.workspace_preview_unsupported
        } catch (_: AttachmentException.InvalidInput) {
            if (!closed && current()) failure = R.string.workspace_preview_unsupported
        } catch (_: WorkspaceUnsupportedPreview) {
            if (!closed && current()) failure = R.string.workspace_preview_unsupported
        } catch (_: Exception) {
            if (!closed && current()) failure = R.string.workspace_preview_failed
        } finally {
            if (request.job === opening) request.job = null
            val handle = acquired
            if (access === handle) access = null
            if (handle != null) {
                try { handle.stop() } finally { handle.close() }
            }
        }
    }

    if (!closed && current()) {
        AlertDialog(
            modifier = Modifier.testTag("workspaceAttachmentPreview"),
            onDismissRequest = ::dismiss,
            title = { Text(file.name, maxLines = 2, overflow = TextOverflow.Ellipsis) },
            text = {
                val problem = failure
                when (val visible = body) {
                    is WorkspacePreviewBody.Raster -> Image(
                        visible.image.asImageBitmap(), file.name,
                        Modifier.fillMaxWidth().heightIn(max = 480.dp).testTag("workspacePreviewImage"),
                        contentScale = ContentScale.Fit,
                    )
                    is WorkspacePreviewBody.Text -> Text(
                        visible.content,
                        Modifier.fillMaxWidth().heightIn(max = 440.dp)
                            .verticalScroll(rememberScrollState()).testTag("workspacePreviewText"),
                        style = WorkspaceBody,
                    )
                    null -> if (problem == null) CircularProgressIndicator() else Text(stringResource(problem))
                }
            },
            confirmButton = {
                TextButton(::dismiss, modifier = Modifier.testTag("workspacePreviewClose")) {
                    Text(stringResource(R.string.workspace_preview_close))
                }
            },
        )
    }
}

/** Хранит задачу запроса, чтобы Back и уход в фон отзывали её синхронно. */
private class WorkspacePreviewRequest {
    var job: Job? = null
}
