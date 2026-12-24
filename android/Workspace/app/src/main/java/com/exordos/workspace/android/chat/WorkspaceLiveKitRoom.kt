package com.exordos.workspace.android.chat

import android.content.Context
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.exordos.workspace.android.shell.WorkspaceText
import io.livekit.android.ConnectOptions
import io.livekit.android.LiveKit
import io.livekit.android.events.RoomEvent
import io.livekit.android.events.collect
import io.livekit.android.renderer.SurfaceViewRenderer
import io.livekit.android.room.Room
import io.livekit.android.room.participant.Participant
import io.livekit.android.room.track.Track
import io.livekit.android.room.track.VideoTrack
import io.livekit.android.util.LoggingLevel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal enum class WorkspaceRoomConnection { Connecting, Connected, Reconnecting, Disconnected }

internal data class WorkspaceRoomState(
    val phase: WorkspaceRoomConnection,
    val reconnectEpoch: Long = 0,
)

internal enum class WorkspaceCallDevice { Microphone, Camera }

/** Управление одним подключением. Все вызовы оболочки проходят через главный поток. */
internal interface WorkspaceCallRoom {
    val connection: StateFlow<WorkspaceRoomState>
    fun revoke()
    suspend fun setDevice(device: WorkspaceCallDevice, enabled: Boolean): Boolean

    @Composable
    fun Video(modifier: Modifier) {}
}

/** SDK получает секрет только на стеке вызова connect. Этот объект служит одной попытке входа. */
internal class WorkspaceLiveKitRoom(private val context: Context) : WorkspaceCallRoom {
    private val status = MutableStateFlow(WorkspaceRoomState(WorkspaceRoomConnection.Connecting))
    override val connection: StateFlow<WorkspaceRoomState> = status
    private var revoked = false
    private var room: Room? = null
    private var connecting: Job? = null
    private var events: Job? = null
    private val people = MutableStateFlow(emptyList<CallParticipant>())
    private val renderers = mutableMapOf<SurfaceViewRenderer, VideoTrack>()

    suspend fun connect(endpoint: String, token: String) = withContext(Dispatchers.Main.immediate) {
        if (revoked || room != null) throw CancellationException()
        LiveKit.loggingLevel = LoggingLevel.OFF
        LiveKit.enableWebRTCLogging = false
        val sdk = LiveKit.create(context.applicationContext)
        room = sdk
        connecting = currentCoroutineContext().job
        try {
            val listener = CoroutineScope(Dispatchers.Main.immediate)
            events = listener.launch(start = CoroutineStart.UNDISPATCHED) {
                sdk.events.collect { event ->
                    if (room != sdk || revoked) return@collect
                    when (event) {
                        is RoomEvent.Reconnecting -> {
                            val previous = status.value
                            status.value = WorkspaceRoomState(WorkspaceRoomConnection.Reconnecting, previous.reconnectEpoch + 1)
                        }
                        is RoomEvent.Reconnected -> setPhase(WorkspaceRoomConnection.Connected)
                        is RoomEvent.Disconnected -> setPhase(WorkspaceRoomConnection.Disconnected)
                        else -> Unit
                    }
                    participants(sdk)
                }
            }
            sdk.connect(endpoint, token, ConnectOptions(audio = false, video = false))
            currentCoroutineContext().ensureActive()
            if (revoked || room != sdk) throw CancellationException()
            participants(sdk)
            if (status.value.phase != WorkspaceRoomConnection.Disconnected) {
                setPhase(WorkspaceRoomConnection.Connected)
            } else {
                throw IllegalStateException()
            }
        } catch (failure: Throwable) {
            connecting = null
            if (room == sdk) revoke()
            throw failure
        } finally {
            connecting = null
        }
    }

    /** Немедленно отключает публикацию и закрывает клиент при отзыве экрана. */
    override fun revoke() {
        revoked = true
        val sdk = room
        room = null
        events?.cancel()
        events = null
        connecting?.cancel()
        connecting = null
        renderers.keys.toList().forEach(::releaseRenderer)
        people.value = emptyList()
        setPhase(WorkspaceRoomConnection.Disconnected)
        // Отзыв остаётся идемпотентным даже при сбое медиадрайвера.
        if (sdk != null) {
            runCatching { sdk.disconnect() }
            runCatching { sdk.release() }
        }
    }

    override suspend fun setDevice(device: WorkspaceCallDevice, enabled: Boolean): Boolean =
        withContext(Dispatchers.Main.immediate) {
            val sdk = room ?: return@withContext false
            if (revoked || enabled && status.value.phase != WorkspaceRoomConnection.Connected) return@withContext false
            val changed = when (device) {
                WorkspaceCallDevice.Microphone -> sdk.localParticipant.setMicrophoneEnabled(enabled)
                WorkspaceCallDevice.Camera -> sdk.localParticipant.setCameraEnabled(enabled)
            }
            if (room != sdk || revoked) return@withContext false
            if (changed && !enabled) {
                val source = when (device) {
                    WorkspaceCallDevice.Microphone -> Track.Source.MICROPHONE
                    WorkspaceCallDevice.Camera -> Track.Source.CAMERA
                }
                // Снятие публикации останавливает локальный трек и исключает его возобновление SDK.
                sdk.localParticipant.getTrackPublication(source)?.track?.let {
                    sdk.localParticipant.unpublishTrack(it, stopOnUnpublish = true)
                }
            }
            participants(sdk)
            changed
        }

    private fun participants(sdk: Room) {
        people.value = (listOf(sdk.localParticipant) + sdk.remoteParticipants.values).mapIndexed { index, person ->
            CallParticipant(
                key = person.sid.value,
                name = person.name?.takeIf(String::isNotBlank),
                local = index == 0,
                video = person.visibleVideo(),
                room = sdk,
            )
        }
    }

    private fun setPhase(phase: WorkspaceRoomConnection) {
        status.value = status.value.copy(phase = phase)
    }

    @Composable
    override fun Video(modifier: Modifier) {
        val members by people.collectAsState()
        LazyVerticalGrid(GridCells.Adaptive(144.dp), modifier) {
            items(members, key = { it.key }) { member ->
                CallParticipantTile(member, { newRenderer(member, it) }, ::releaseRenderer)
            }
        }
    }

    private fun newRenderer(member: CallParticipant, context: Context): SurfaceViewRenderer {
        val renderer = SurfaceViewRenderer(context)
        val track = member.video
        if (room === member.room && !revoked && track != null) {
            member.room.initVideoRenderer(renderer)
            renderer.setMirror(member.local)
            track.addRenderer(renderer)
            renderers[renderer] = track
        }
        return renderer
    }

    private fun releaseRenderer(renderer: SurfaceViewRenderer) {
        val track = renderers.remove(renderer) ?: return
        // AndroidView может освободить вид после синхронного отзыва всей комнаты.
        try {
            runCatching { track.removeRenderer(renderer) }
        } finally {
            runCatching { renderer.release() }
        }
    }
}

private data class CallParticipant(
    val key: String,
    val name: String?,
    val local: Boolean,
    val video: VideoTrack?,
    val room: Room,
)

private fun Participant.visibleVideo(): VideoTrack? =
    videoTrackPublications.firstOrNull { (publication, track) -> !publication.muted && track is VideoTrack }
        ?.second as? VideoTrack

@Composable
private fun CallParticipantTile(
    member: CallParticipant,
    createRenderer: (Context) -> SurfaceViewRenderer,
    releaseRenderer: (SurfaceViewRenderer) -> Unit,
) {
    val name = member.name ?: androidx.compose.ui.res.stringResource(
        if (member.local) com.exordos.workspace.android.R.string.chat_call_self
        else com.exordos.workspace.android.R.string.chat_call_participant,
    )
    Box(Modifier.fillMaxWidth().aspectRatio(1f), contentAlignment = Alignment.Center) {
        val track = member.video
        if (track != null) {
            androidx.compose.runtime.key(member.room, track) {
                AndroidView(
                    factory = createRenderer,
                    onReset = null,
                    onRelease = releaseRenderer,
                    modifier = Modifier.matchParentSize(),
                )
            }
        }
        Text(name, Modifier.align(Alignment.BottomCenter), color = WorkspaceText)
    }
}
