package com.exordos.workspace.android.chat

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

internal interface WorkspaceCallsSource {
    suspend fun list(): List<WorkspaceCallListItem>
    suspend fun check(id: String): WorkspaceCallStatusUi
    suspend fun create(id: String): WorkspaceCallListItem
    suspend fun join(id: String, room: WorkspaceCallRoom): WorkspaceCallAccess
}

internal interface WorkspaceCallAccess {
    suspend fun leave()
    fun stop()
    fun close()
}

internal class WorkspaceCallEnded : Exception()

/** Владеет одной попыткой звонка. После отзыва новый доступ не может попасть в UI. */
internal class WorkspaceCallAttempt(
    val room: WorkspaceCallRoom,
    private val source: WorkspaceCallsSource,
    private val id: String,
) {
    var active by mutableStateOf(true)
        private set
    private var access: WorkspaceCallAccess? = null
    val ready: Boolean get() = access != null

    suspend fun join() {
        var acquired: WorkspaceCallAccess? = null
        try {
            // Захват завершается вместе с передачей результата, даже если экран уже закрыт.
            withContext(NonCancellable) {
                if (active) acquired = source.join(id, room)
            }
            currentCoroutineContext().ensureActive()
            if (active) {
                access = acquired
                acquired = null
            }
        } finally {
            acquired?.let {
                try { it.stop() } finally { it.close() }
            }
        }
    }

    /** Для паузы и смены истории отзыв происходит непосредственно в обработчике события. */
    fun revoke() {
        if (!active) return
        active = false
        val current = access
        access = null
        try {
            room.revoke()
        } finally {
            if (current != null) {
                try { current.stop() } finally { current.close() }
            }
        }
    }

    /** По явному нажатию выключает медиа сразу, затем ждёт ограниченную сверку выхода. */
    fun leave(scope: CoroutineScope) {
        if (!active) return
        active = false
        val current = access
        access = null
        try {
            room.revoke()
        } finally {
            if (current != null) scope.launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    withTimeoutOrNull(TimeUnit.SECONDS.toMillis(5)) { current.leave() }
                } catch (_: Exception) {
                    // Закрытие комнаты локально уже состоялось. Core завершает условный leave.
                } finally {
                    try { current.stop() } finally { current.close() }
                }
            }
        }
    }
}

/** Показывает звонки только в пределах истории, подтвердившей способность Core. */
@Composable
internal fun ConnectedWorkspaceCalls(
    source: WorkspaceCallsSource,
    knownCall: WorkspaceCallListItem?,
    isCurrent: () -> Boolean,
    editors: WorkspaceEditingSession? = null,
    creationId: () -> String,
    clearCreation: (String) -> Unit,
    onBack: () -> Unit,
    createRoom: (() -> WorkspaceCallRoom)? = null,
    permissionGranted: ((String) -> Boolean)? = null,
    permissionRequest: ((String, (Boolean) -> Unit) -> Unit)? = null,
) {
    val context = LocalContext.current
    val current by rememberUpdatedState(isCurrent)
    val leaveScreen by rememberUpdatedState(onBack)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val scope = rememberCoroutineScope()
    var foreground by remember(lifecycle) {
        mutableStateOf(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))
    }
    var selected by remember(source, knownCall) { mutableStateOf(knownCall) }
    var status by remember(source) { mutableStateOf(WorkspaceCallStatusUi.Checking) }
    var calls by remember(source) { mutableStateOf<List<WorkspaceCallListItem>?>(null) }
    var listFailed by remember(source) { mutableStateOf(false) }
    var notice by remember(source) { mutableStateOf<Int?>(null) }
    var busy by remember(source) { mutableStateOf(false) }
    var command by remember(source) { mutableStateOf<Job?>(null) }
    var deviceCommand by remember(source) { mutableStateOf<Job?>(null) }
    var refresh by remember(source) { mutableStateOf(0) }
    var attempt by remember(source) { mutableStateOf<WorkspaceCallAttempt?>(null) }
    var phase by remember(source) { mutableStateOf(WorkspaceRoomPhase.Connecting) }
    var stoppedReconnectEpoch by remember(source) { mutableLongStateOf(0) }
    var microphone by remember(source) { mutableStateOf(false) }
    var camera by remember(source) { mutableStateOf(false) }
    var pendingPermission by remember(source) {
        mutableStateOf<Pair<WorkspaceCallAttempt, WorkspaceCallDevice>?>(null)
    }
    // У результата Android нет идентификатора команды. До его прихода новый запрос не запускается.
    var permissionInFlight by remember { mutableStateOf(false) }
    var mediaBusy by remember(source) { mutableStateOf(false) }
    val allowed = { foreground && current() }

    fun closeRoom(explicit: Boolean) {
        val active = attempt
        attempt = null
        pendingPermission = null
        deviceCommand?.cancel()
        deviceCommand = null
        microphone = false
        camera = false
        mediaBusy = false
        if (explicit) active?.leave(scope) else active?.revoke()
        command?.cancel()
        command = null
        busy = false
    }

    DisposableEffect(lifecycle, source, editors) {
        val revoke = { closeRoom(explicit = false) }
        editors?.trackCall(revoke)
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_START) foreground = true
            if (event == Lifecycle.Event.ON_STOP) {
                foreground = false
                closeRoom(explicit = false)
            }
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            editors?.untrackCall(revoke)
            revoke()
        }
    }

    LaunchedEffect(source, selected, refresh, foreground) {
        val target = selected
        if (!allowed()) return@LaunchedEffect
        if (target == null) {
            listFailed = false
            try {
                val rows = source.list()
                if (allowed()) calls = rows
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                if (allowed()) listFailed = true
            }
        } else {
            status = WorkspaceCallStatusUi.Checking
            try {
                val confirmed = source.check(target.id)
                if (allowed() && selected == target) status = confirmed
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                if (allowed() && selected == target) status = WorkspaceCallStatusUi.Unavailable
            }
        }
    }

    LaunchedEffect(attempt) {
        val joined = attempt ?: return@LaunchedEffect
        joined.room.connection.collect { connection ->
            if (attempt != joined || !joined.active || !allowed()) return@collect
            if (connection.phase == WorkspaceRoomConnection.Disconnected) {
                if (joined.ready) {
                    closeRoom(explicit = false)
                    notice = R.string.chat_call_disconnected
                    refresh++
                }
                return@collect
            }
            if (connection.reconnectEpoch > stoppedReconnectEpoch) {
                // Даже если Connected пришёл следом и StateFlow пропустил Reconnecting,
                // остаётся счётчик события. До подтверждения остановки включение заблокировано.
                phase = WorkspaceRoomPhase.Reconnecting
                pendingPermission = null
                val inFlight = deviceCommand
                mediaBusy = true
                val stopped = try {
                    withTimeoutOrNull(1_500) {
                        inFlight?.cancelAndJoin()
                        val micOff = joined.room.setDevice(WorkspaceCallDevice.Microphone, false)
                        val cameraOff = joined.room.setDevice(WorkspaceCallDevice.Camera, false)
                        micOff && cameraOff
                    } == true
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    false
                }
                if (attempt != joined || !joined.active || !allowed()) return@collect
                microphone = false
                camera = false
                mediaBusy = false
                if (!stopped) {
                    closeRoom(explicit = false)
                    notice = R.string.chat_call_disconnected
                    return@collect
                }
                stoppedReconnectEpoch = connection.reconnectEpoch
            }
            val latest = joined.room.connection.value
            if (latest.reconnectEpoch != stoppedReconnectEpoch) return@collect
            when (latest.phase) {
                WorkspaceRoomConnection.Connecting -> phase = WorkspaceRoomPhase.Connecting
                WorkspaceRoomConnection.Connected -> if (joined.ready) phase = WorkspaceRoomPhase.Connected
                WorkspaceRoomConnection.Reconnecting -> phase = WorkspaceRoomPhase.Reconnecting
                WorkspaceRoomConnection.Disconnected -> Unit // Обрабатывается отдельным уведомлением потока.
            }
        }
    }

    fun changeDevice(target: WorkspaceCallAttempt, device: WorkspaceCallDevice, enabled: Boolean) {
        val epoch = target.room.connection.value.reconnectEpoch
        if (target != attempt || !target.active || !allowed() || mediaBusy ||
            enabled && (phase != WorkspaceRoomPhase.Connected || epoch != stoppedReconnectEpoch)
        ) return
        mediaBusy = true
        notice = null
        deviceCommand = scope.launch {
            try {
                val changed = target.room.setDevice(device, enabled)
                if (target != attempt || !target.active || !allowed() ||
                    target.room.connection.value.reconnectEpoch != epoch
                ) return@launch
                if (changed) {
                    when (device) {
                        WorkspaceCallDevice.Microphone -> microphone = enabled
                        WorkspaceCallDevice.Camera -> camera = enabled
                    }
                } else notice = R.string.chat_call_device_failed
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                if (target == attempt && target.active && allowed()) notice = R.string.chat_call_device_failed
            } finally {
                if (target == attempt && phase == WorkspaceRoomPhase.Connected) mediaBusy = false
            }
        }
    }

    fun permissionResult(granted: Boolean) {
        val requested = pendingPermission
        pendingPermission = null
        permissionInFlight = false
        if (requested != null && requested.first == attempt && requested.first.active && allowed()) {
            if (granted) changeDevice(requested.first, requested.second, true)
            else notice = R.string.chat_call_permission_denied
        }
    }
    val requestPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(), ::permissionResult,
    )

    fun toggle(device: WorkspaceCallDevice) {
        val active = attempt ?: return
        if (!allowed() || !active.active || mediaBusy || permissionInFlight) return
        val enabled = when (device) {
            WorkspaceCallDevice.Microphone -> !microphone
            WorkspaceCallDevice.Camera -> !camera
        }
        if (enabled && (phase != WorkspaceRoomPhase.Connected ||
            active.room.connection.value.reconnectEpoch != stoppedReconnectEpoch)
        ) return
        val permission = when (device) {
            WorkspaceCallDevice.Microphone -> Manifest.permission.RECORD_AUDIO
            WorkspaceCallDevice.Camera -> Manifest.permission.CAMERA
        }
        val granted = permissionGranted?.invoke(permission)
            ?: (context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED)
        if (!enabled || granted) {
            changeDevice(active, device, enabled)
        } else {
            pendingPermission = active to device
            permissionInFlight = true
            if (permissionRequest == null) requestPermission.launch(permission)
            else permissionRequest(permission, ::permissionResult)
        }
    }

    val active = attempt
    if (active != null) {
        WorkspaceCallRoomScreen(
            phase, microphone, camera, mediaBusy || permissionInFlight, notice,
            onMicrophone = { toggle(WorkspaceCallDevice.Microphone) },
            onCamera = { toggle(WorkspaceCallDevice.Camera) },
            onLeave = { closeRoom(explicit = true); refresh++ },
            video = { active.room.Video(it) },
        )
    } else {
        WorkspaceCallsScreen(
            calls, listFailed, selected, status, busy, canCreate = foreground, notice = notice,
            onSelect = { selected = it; notice = null },
            onRetry = { notice = null; refresh++ },
            onCreate = {
                if (allowed() && !busy) {
                    busy = true
                    notice = null
                    command = scope.launch {
                        val id = creationId()
                        try {
                            val created = source.create(id)
                            if (allowed()) {
                                clearCreation(id)
                                selected = created
                            }
                        } catch (cancelled: CancellationException) {
                            throw cancelled
                        } catch (_: Exception) {
                            if (allowed()) notice = R.string.chat_call_create_failed
                        } finally {
                            busy = false
                        }
                    }
                }
            },
            onJoin = {
                val row = selected
                if (row != null && !busy && allowed() && status == WorkspaceCallStatusUi.Active && attempt == null) {
                    val room = createRoom?.invoke() ?: WorkspaceLiveKitRoom(context.applicationContext)
                    val joined = WorkspaceCallAttempt(room, source, row.id)
                    phase = WorkspaceRoomPhase.Connecting
                    stoppedReconnectEpoch = 0
                    attempt = joined
                    notice = null
                    busy = true
                    command = scope.launch {
                        try {
                            joined.join()
                            if (allowed() && attempt == joined && joined.ready) {
                                val connected = joined.room.connection.value
                                when (connected.phase) {
                                    WorkspaceRoomConnection.Disconnected -> {
                                        closeRoom(explicit = false)
                                        notice = R.string.chat_call_disconnected
                                    }
                                    WorkspaceRoomConnection.Reconnecting -> phase = WorkspaceRoomPhase.Reconnecting
                                    else -> if (connected.reconnectEpoch == stoppedReconnectEpoch) {
                                        phase = WorkspaceRoomPhase.Connected
                                    }
                                }
                            }
                        } catch (cancelled: CancellationException) {
                            throw cancelled
                        } catch (ended: WorkspaceCallEnded) {
                            if (attempt == joined) {
                                closeRoom(explicit = false)
                                status = WorkspaceCallStatusUi.Ended
                            }
                        } catch (_: Exception) {
                            if (attempt == joined) {
                                closeRoom(explicit = false)
                                notice = R.string.chat_call_join_failed
                            }
                        } finally {
                            if (attempt == joined) busy = false
                        }
                    }
                }
            },
            onBack = {
                command?.cancel()
                command = null
                busy = false
                notice = null
                if (selected == null || knownCall != null) leaveScreen() else selected = null
            },
        )
    }
}
