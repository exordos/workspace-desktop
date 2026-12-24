package com.exordos.workspace.android.shell

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import java.io.IOException
import java.io.FileNotFoundException
import java.io.InputStream
import java.io.OutputStream
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.runInterruptible
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.withContext
import uniffi.workspace_android.AttachmentStaging
import uniffi.workspace_android.WorkspaceAttachmentInfo
import uniffi.workspace_android.WorkspaceAttachmentReader

private const val AttachmentChunkBytes = 64 * 1024
private const val BinaryMimeType = "application/octet-stream"
private val WorkspaceExportSlots = Semaphore(2)

internal data class WorkspaceDocumentInfo(val name: String, val mimeType: String?, val sizeBytes: Long? = null)

/** Подтверждённый результат собственного запроса создания документа. */
internal class WorkspaceCreatedDocument private constructor(internal val uri: Uri) {
    companion object {
        fun fromCreateResult(context: Context, requested: Boolean, accepted: Boolean, uri: Uri?): WorkspaceCreatedDocument? {
            if (!requested || !accepted || uri?.scheme != ContentResolver.SCHEME_CONTENT ||
                !DocumentsContract.isDocumentUri(context, uri)) return null
            return WorkspaceCreatedDocument(uri)
        }
    }
}

/** Удерживает факт запроса при пересоздании Activity, но отзывает получателя при выходе с экрана. */
internal class WorkspaceDocumentExportHost(private val state: SavedStateHandle) : ViewModel() {
    private var claimant: Any? = null
    private var callback: ((WorkspaceCreatedDocument?) -> Boolean)? = null

    fun request(client: Any, onResult: (WorkspaceCreatedDocument?) -> Boolean): Boolean {
        if (state.get<Boolean>("awaitingDocument") == true) return false
        state["awaitingDocument"] = true
        claimant = client
        callback = onResult
        return true
    }

    fun detach(client: Any) {
        if (claimant === client) {
            claimant = null
            callback = null
        }
    }

    fun receive(context: Context, accepted: Boolean, uri: Uri?): WorkspaceCreatedDocument? {
        val requested = state.get<Boolean>("awaitingDocument") == true
        val document = WorkspaceCreatedDocument.fromCreateResult(context, requested, accepted, uri)
        val listener = callback
        state["awaitingDocument"] = false
        claimant = null
        callback = null
        return document.takeUnless { listener?.invoke(document) == true }
    }
}

private class WorkspaceDocumentExporter(
    val host: WorkspaceDocumentExportHost,
    val launch: (WorkspaceAttachmentInfo) -> Unit,
)

private val LocalWorkspaceDocumentExporter = staticCompositionLocalOf<WorkspaceDocumentExporter?> { null }

/** Держит один launcher над всеми маршрутами, чтобы получить результат даже после их закрытия. */
@Composable
internal fun WorkspaceDocumentExports(host: WorkspaceDocumentExportHost, content: @Composable () -> Unit) {
    val context = LocalContext.current.applicationContext
    val scope = rememberCoroutineScope()
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val resultIntent = result.data
        val writable = ((resultIntent?.flags ?: 0) and Intent.FLAG_GRANT_WRITE_URI_PERMISSION) != 0
        host.receive(context, result.resultCode == Activity.RESULT_OK && writable, resultIntent?.data)?.let { document ->
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                withContext(NonCancellable + Dispatchers.IO) { context.contentResolver.discardCreatedDocument(document) }
            }
        }
    }
    val exporter = remember(host, launcher, context) {
        WorkspaceDocumentExporter(host) { info ->
            try {
                launcher.launch(Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = info.contentType?.asDocumentMimeType() ?: BinaryMimeType
                    putExtra(Intent.EXTRA_TITLE, info.name.asDocumentName())
                })
            } catch (_: ActivityNotFoundException) {
                host.receive(context, accepted = false, uri = null)
            }
        }
    }
    CompositionLocalProvider(LocalWorkspaceDocumentExporter provides exporter, content = content)
}

/** Запрашивает временный доступ к одному документу, который пользователь выбрал сам. */
@Composable
internal fun rememberWorkspaceDocumentPicker(
    mimeTypes: Array<String> = arrayOf("*/*"),
    onPicked: (Uri?) -> Unit,
): () -> Boolean {
    val callback = rememberUpdatedState(onPicked)
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        callback.value(uri?.takeIf { it.scheme == ContentResolver.SCHEME_CONTENT })
    }
    return {
        try {
            launcher.launch(mimeTypes)
            true
        } catch (_: ActivityNotFoundException) {
            false
        } catch (_: SecurityException) {
            false
        }
    }
}

/** Запрашивает явное место сохранения. После выгрузки Android не запускает просмотр файла. */
@Composable
internal fun rememberWorkspaceDocumentExport(onTarget: (WorkspaceCreatedDocument?) -> Boolean): (WorkspaceAttachmentInfo) -> Unit {
    val callback = rememberUpdatedState(onTarget)
    val exporter = LocalWorkspaceDocumentExporter.current
    val client = remember { Any() }
    DisposableEffect(exporter, client) { onDispose { exporter?.host?.detach(client) } }
    return { info ->
        if (exporter != null && exporter.host.request(client) { callback.value(it) }) exporter.launch(info)
        else callback.value(null)
    }
}

/** Копирует выбранный content URI порциями и прекращает приём при любом выходе из операции. */
internal suspend fun <T> withStagedWorkspaceDocument(
    resolver: ContentResolver,
    uri: Uri,
    create: (WorkspaceDocumentInfo) -> AttachmentStaging,
    use: suspend (AttachmentStaging) -> T,
): T {
    var staging: AttachmentStaging? = null
    try {
        withContext(Dispatchers.IO) {
            uri.requireContentDocument()
            val acquired = create(resolver.documentInfo(uri))
            staging = acquired
            resolver.openInputStream(uri)?.use { input ->
                copyWorkspaceInput(input, acquired::appendChunk)
            } ?: throw IOException("Document provider did not open the selected file")
        }
        currentCoroutineContext().ensureActive()
        return use(checkNotNull(staging))
    } finally {
        staging?.let { resource ->
            withContext(NonCancellable + Dispatchers.IO) {
                try { resource.stop() } finally { resource.close() }
            }
        }
    }
}

/** Сохраняет подтверждённое вложение только в документ, выбранный через CreateDocument. */
internal suspend fun saveWorkspaceAttachment(
    resolver: ContentResolver,
    target: WorkspaceCreatedDocument,
    isCurrent: () -> Boolean = { true },
    open: suspend () -> WorkspaceAttachmentReader,
) {
    var reader: WorkspaceAttachmentReader? = null
    var complete = false
    var admitted = false
    try {
        // Пока открытие возвращает только готовый reader, учитываем и ещё не завершённые открытия.
        WorkspaceExportSlots.acquire()
        admitted = true
        if (!isCurrent()) throw CancellationException("The attachment route changed")
        val resource = withContext(NonCancellable) { open().also { reader = it } }
        withContext(Dispatchers.IO) {
            if (!isCurrent()) throw CancellationException("The attachment route changed")
            resource.info()
            resolver.openOutputStream(target.uri, "wt")?.use { output ->
                copyWorkspaceOutput(output, isCurrent, resource::readChunk)
            } ?: throw IOException("Document provider did not open the save destination")
            currentCoroutineContext().ensureActive()
            if (!isCurrent()) throw CancellationException("The attachment route changed")
            complete = true
        }
    } finally {
        try {
            withContext(NonCancellable + Dispatchers.IO) {
                try {
                    reader?.let { resource ->
                        try { resource.stop() } finally { resource.close() }
                    }
                } finally {
                    if (!complete) resolver.discardCreatedDocument(target)
                }
            }
        } finally {
            if (admitted) WorkspaceExportSlots.release()
        }
    }
}

internal suspend fun copyWorkspaceInput(input: InputStream, append: (ByteArray) -> Unit) {
    val chunk = ByteArray(AttachmentChunkBytes)
    while (true) {
        val size = runInterruptible { input.read(chunk) }
        currentCoroutineContext().ensureActive()
        if (size < 0) return
        if (size > 0) append(chunk.copyOf(size))
    }
}

internal suspend fun copyWorkspaceOutput(output: OutputStream, isCurrent: () -> Boolean = { true }, read: (UInt) -> ByteArray) {
    while (true) {
        currentCoroutineContext().ensureActive()
        if (!isCurrent()) throw CancellationException("The attachment route changed")
        val chunk = read(AttachmentChunkBytes.toUInt())
        if (!isCurrent()) throw CancellationException("The attachment route changed")
        if (chunk.isEmpty()) return
        runInterruptible { output.write(chunk) }
    }
}

private fun Uri.requireContentDocument() {
    if (scheme != ContentResolver.SCHEME_CONTENT) throw IOException("Expected a document URI")
}

private fun ContentResolver.documentInfo(uri: Uri): WorkspaceDocumentInfo {
    val metadata = query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { cursor ->
        if (cursor.moveToFirst()) {
            val name = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME).takeIf { it >= 0 }?.let(cursor::getString)
            val size = cursor.getColumnIndex(OpenableColumns.SIZE).takeIf { it >= 0 && !cursor.isNull(it) }
                ?.let(cursor::getLong)?.takeIf { it >= 0 }
            name to size
        } else null
    }
    return WorkspaceDocumentInfo(metadata?.first.orEmpty().asDocumentName(), getType(uri)?.asDocumentMimeType(), metadata?.second)
}

/** Убирает незавершённый результат CreateDocument, если провайдер разрешает удаление. */
private fun ContentResolver.discardCreatedDocument(target: WorkspaceCreatedDocument) {
    try {
        DocumentsContract.deleteDocument(this, target.uri)
    } catch (_: FileNotFoundException) {
        // Документ уже отсутствует.
    } catch (_: SecurityException) {
        // Провайдер может разрешить запись без удаления.
    } catch (_: UnsupportedOperationException) {
        // Некоторые провайдеры не поддерживают удаление.
    } catch (_: IllegalArgumentException) {
        // У провайдера может не быть подходящего document ID.
    }
}

private fun String.asDocumentName(): String = filterNot { it.isISOControl() }
    .replace('/', '_').replace('\\', '_').trim().trim('.').take(240).ifBlank { "attachment" }

private fun String.asDocumentMimeType(): String? = trim().lowercase(java.util.Locale.ROOT)
    .takeIf { it.matches(Regex("[a-z0-9][a-z0-9!#$&^_.+-]*/[a-z0-9][a-z0-9!#$&^_.+-]*")) }
