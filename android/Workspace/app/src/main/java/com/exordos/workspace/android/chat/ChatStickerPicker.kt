package com.exordos.workspace.android.chat

import android.graphics.ImageDecoder
import android.graphics.drawable.AnimatedImageDrawable
import android.graphics.drawable.Drawable
import android.widget.ImageView
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.readWorkspaceSection
import java.io.IOException
import java.nio.ByteBuffer
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.ChatStickerCategory
import uniffi.workspace_android.ChatStickerEntry
import uniffi.workspace_android.ChatStickerImage
import uniffi.workspace_android.ChatStickerPage
import uniffi.workspace_android.ChatStickerQuery
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException

/** Не теряет исход локальной очереди, если Android пересоздал диалог во время вызова. */
internal class ChatStickerSubmission {
    var busy by mutableStateOf(false)
        private set
    var uncertain by mutableStateOf(false)
        private set
    var problem by mutableStateOf<Int?>(null)
        private set
    var completed by mutableStateOf(false)
        private set

    fun submit(scope: CoroutineScope, stickerId: String, send: suspend (String) -> Unit) {
        if (busy || uncertain) return
        busy = true
        problem = null
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                send(stickerId)
                ensureActive()
                completed = true
            } catch (issue: SectionWriteException) {
                ensureActive()
                uncertain = issue is SectionWriteException.UnknownOutcome
                problem = issue.messageResource()
            } finally {
                busy = false
            }
        }
    }

    fun consumeCompletion() { completed = false }
}

/** Выбирает подтверждённую карточку из каталога, отправка требует отдельного действия. */
@Composable
internal fun ChatStickerPicker(
    list: suspend (ChatStickerQuery) -> ChatStickerPage,
    load: suspend (String) -> ChatStickerImage,
    favorite: suspend (String, Boolean) -> Unit,
    send: suspend (String) -> Unit,
    onSent: () -> Unit,
    onDismiss: () -> Unit,
    submission: ChatStickerSubmission? = null,
    submissionScope: CoroutineScope? = null,
) {
    val scope = rememberCoroutineScope()
    val sender = submission ?: remember { ChatStickerSubmission() }
    var query by remember { mutableStateOf("") }
    var favoriteOnly by remember { mutableStateOf(false) }
    var category by remember { mutableStateOf<ChatStickerCategory?>(null) }
    var selected by remember { mutableStateOf<ChatStickerEntry?>(null) }
    var revision by remember { mutableIntStateOf(0) }
    var favoriteProblem by remember { mutableStateOf<Int?>(null) }
    var favoriteBusy by remember { mutableStateOf(false) }
    val busy = favoriteBusy || sender.busy
    val uncertain = sender.uncertain
    LaunchedEffect(sender.completed) {
        if (sender.completed) {
            sender.consumeCompletion()
            onSent()
        }
    }

    fun toggleFavorite() {
        val sticker = selected ?: return
        if (favoriteBusy || sender.busy || uncertain) return
        favoriteBusy = true
        favoriteProblem = null
        scope.launch {
            try {
                favorite(sticker.id, !sticker.favorite)
                ensureActive()
                selected = null
                revision++
            } catch (issue: SectionWriteException) {
                ensureActive()
                favoriteProblem = issue.messageResource()
            } finally {
                favoriteBusy = false
            }
        }
    }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = { Text(stringResource(R.string.chat_stickers)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    query, { query = it.take(128); selected = null },
                    enabled = !busy && !uncertain,
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth().testTag("chatStickerSearch"),
                    label = { Text(stringResource(R.string.chat_sticker_search)) },
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    FilterChip(
                        selected = favoriteOnly, enabled = !busy && !uncertain,
                        onClick = { favoriteOnly = !favoriteOnly; selected = null },
                        label = { Text(stringResource(R.string.chat_sticker_favorites)) },
                    )
                    FilterChip(
                        selected = category == ChatStickerCategory.GIF, enabled = !busy && !uncertain,
                        onClick = {
                            category = if (category == ChatStickerCategory.GIF) null else ChatStickerCategory.GIF
                            selected = null
                        },
                        label = { Text(stringResource(R.string.chat_sticker_gifs)) },
                    )
                }
                key(query, favoriteOnly, category, revision) {
                    ChatStickerResults(
                        ChatStickerQuery(query.trim().takeIf(String::isNotEmpty), favoriteOnly, category, null),
                        list, load, selected?.id, !busy && !uncertain, { selected = it },
                    )
                }
                selected?.let { sticker ->
                    TextButton(onClick = ::toggleFavorite, enabled = !busy && !uncertain) {
                        Text(stringResource(if (sticker.favorite) R.string.chat_sticker_unfavorite else R.string.chat_sticker_favorite))
                    }
                }
                (favoriteProblem ?: sender.problem)?.let { Text(stringResource(it)) }
            }
        },
        confirmButton = {
            TextButton(
                onClick = { selected?.id?.let { id -> sender.submit(submissionScope ?: scope, id, send) } },
                enabled = selected != null && !busy && !uncertain,
                modifier = Modifier.testTag("chatStickerSend"),
            ) { Text(stringResource(R.string.chat_message_send)) }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, enabled = !busy) { Text(stringResource(R.string.chat_message_cancel)) }
        },
    )
}

@Composable
private fun ChatStickerResults(
    query: ChatStickerQuery,
    list: suspend (ChatStickerQuery) -> ChatStickerPage,
    load: suspend (String) -> ChatStickerImage,
    selectedId: String?,
    enabled: Boolean,
    onSelect: (ChatStickerEntry) -> Unit,
) {
    var rows by remember { mutableStateOf(emptyList<ChatStickerEntry>()) }
    var marker by remember { mutableStateOf<String?>(null) }
    var requested by remember { mutableStateOf<String?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    var loading by remember { mutableStateOf(true) }
    var failed by remember { mutableStateOf(false) }
    LaunchedEffect(attempt) {
        loading = true
        failed = false
        if (attempt == 0 && query.query != null) delay(200)
        when (val result = readWorkspaceSection { list(query.copy(pageMarker = requested)) }) {
            is SectionRead.Data -> {
                rows = (rows + result.value.items).distinctBy { it.id }
                marker = result.value.nextPageMarker?.takeUnless { it == requested }
            }
            is SectionRead.Failed -> failed = true
            SectionRead.Loading -> Unit
        }
        loading = false
    }
    LazyColumn(Modifier.fillMaxWidth().heightIn(max = 280.dp).selectableGroup()) {
        items(rows, key = { it.id }) { row ->
            Row(
                Modifier.fillMaxWidth().heightIn(min = 60.dp).testTag("chatSticker-${row.id}")
                    .selectable(row.id == selectedId, enabled = enabled, role = Role.RadioButton, onClick = { onSelect(row) }),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                ChatStickerArt(row.id, row.alt.ifBlank { row.title }, load, Modifier.size(56.dp))
                Text(row.title)
            }
        }
        if (loading) item { CircularProgressIndicator(Modifier.size(24.dp)) }
        if (!loading && failed) item {
            TextButton(onClick = { loading = true; attempt++ }) { Text(stringResource(R.string.chat_catalog_retry)) }
        }
        if (!loading && !failed && rows.isEmpty()) item { Text(stringResource(R.string.chat_sticker_empty)) }
        if (!loading && !failed && marker != null) item {
            TextButton(onClick = { requested = marker; loading = true; attempt++ }) {
                Text(stringResource(R.string.chat_sticker_more))
            }
        }
    }
}

/** Декодирует только ограниченные, подтверждённые Core байты стикера. */
@Composable
internal fun ChatStickerArt(
    id: String,
    description: String,
    load: suspend (String) -> ChatStickerImage,
    modifier: Modifier,
) {
    val art by produceState<StateOfStickerArt>(StateOfStickerArt.Loading, id, load) {
        value = try {
            val image = load(id)
            StateOfStickerArt.Ready(withContext(Dispatchers.IO) {
                ImageDecoder.decodeDrawable(ImageDecoder.createSource(ByteBuffer.wrap(image.bytes))) { decoder, info, _ ->
                    val side = maxOf(info.size.width, info.size.height)
                    if (side > 512) decoder.setTargetSampleSize((side + 511) / 512)
                }
            })
        } catch (_: SectionReadException) {
            StateOfStickerArt.Failed
        } catch (_: IOException) {
            StateOfStickerArt.Failed
        }
    }
    val drawable = when (val image = art) {
        StateOfStickerArt.Loading -> {
            CircularProgressIndicator(modifier.size(24.dp))
            return
        }
        StateOfStickerArt.Failed -> {
            Text(stringResource(R.string.chat_sticker_image_failed), modifier)
            return
        }
        is StateOfStickerArt.Ready -> image.drawable
    }
    AndroidView(
        factory = { ImageView(it).apply { scaleType = ImageView.ScaleType.FIT_CENTER } },
        modifier = modifier,
        update = { view ->
            view.contentDescription = description
            if (view.drawable !== drawable) view.setImageDrawable(drawable)
        },
    )
    DisposableEffect(drawable) {
        val animation = drawable as? AnimatedImageDrawable
        animation?.start()
        onDispose { animation?.stop() }
    }
}

private sealed interface StateOfStickerArt {
    data object Loading : StateOfStickerArt
    data object Failed : StateOfStickerArt
    data class Ready(val drawable: Drawable) : StateOfStickerArt
}
