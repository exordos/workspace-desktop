package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText

internal data class WorkspaceCallListItem(val id: String, val date: String?)

enum class WorkspaceCallStatusUi { Checking, Active, Ended, Unavailable }

internal enum class WorkspaceRoomPhase { Connecting, Connected, Reconnecting }

private val CallCardForeground = Color(0xFF72D977)
private val CallCardBackground = Color(0xFF1E2D20)

@Composable
internal fun WorkspaceCallButton(onClick: () -> Unit) {
    IconButton(onClick, Modifier.testTag("chatCallsOpen")) {
        Icon(
            painterResource(R.drawable.ic_workspace_call),
            stringResource(R.string.chat_calls_title),
            tint = WorkspaceSecondary,
        )
    }
}

@Composable
internal fun WorkspaceCallCard(
    time: String?,
    status: WorkspaceCallStatusUi?,
    onOpen: (() -> Unit)?,
    onRetry: (() -> Unit)?,
) {
    val action = when (status) {
        WorkspaceCallStatusUi.Active -> onOpen
        WorkspaceCallStatusUi.Unavailable -> onRetry
        else -> null
    }
    val activeLabel = stringResource(
        if (status == WorkspaceCallStatusUi.Unavailable) R.string.chat_call_retry else R.string.chat_call_open,
    )
    Column(
        Modifier.widthIn(max = 308.dp).fillMaxWidth(0.82f).heightIn(min = 48.dp)
            .clip(RoundedCornerShape(8.dp)).background(CallCardBackground)
            .then(if (action == null) Modifier else Modifier.clickable(
                role = Role.Button, onClickLabel = activeLabel, onClick = action,
            ))
            .padding(horizontal = 12.dp, vertical = 8.dp)
            .testTag("chatCallCard"),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(R.string.chat_call_title), Modifier.weight(1f),
                color = CallCardForeground, style = WorkspaceLabel,
            )
            Icon(painterResource(R.drawable.ic_workspace_call), null, tint = CallCardForeground)
        }
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            val label = when (status) {
                WorkspaceCallStatusUi.Checking -> R.string.chat_call_checking
                WorkspaceCallStatusUi.Active -> R.string.chat_call_active
                WorkspaceCallStatusUi.Ended -> R.string.chat_call_ended
                WorkspaceCallStatusUi.Unavailable -> R.string.chat_call_check_retry
                null -> null
            }
            Box(Modifier.weight(1f)) {
                label?.let {
                    Text(
                        stringResource(it), Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                        color = if (status == WorkspaceCallStatusUi.Unavailable) WorkspaceError else WorkspaceSecondary,
                        style = WorkspaceCaption,
                    )
                }
            }
            time?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
        }
    }
}

@Composable
internal fun WorkspaceCallsScreen(
    calls: List<WorkspaceCallListItem>?,
    listFailed: Boolean,
    selected: WorkspaceCallListItem?,
    selectedStatus: WorkspaceCallStatusUi,
    busy: Boolean,
    canCreate: Boolean,
    notice: Int?,
    onSelect: (WorkspaceCallListItem) -> Unit,
    onRetry: () -> Unit,
    onCreate: () -> Unit,
    onJoin: () -> Unit,
    onBack: () -> Unit,
) {
    BackHandler(onBack = onBack)
    Column(Modifier.fillMaxSize().background(WorkspaceBackground).testTag("chatCalls")) {
        WorkspaceCallHeading(if (selected == null) R.string.chat_calls_title else R.string.chat_call_title, onBack)
        if (selected == null) {
            when {
                listFailed -> TextButton(onRetry, Modifier.testTag("chatCallRetry"), enabled = !busy) {
                    Text(stringResource(R.string.chat_calls_list_failed), color = WorkspaceAccent)
                }
                calls == null -> CircularProgressIndicator(Modifier.padding(16.dp))
                calls.isEmpty() -> Text(
                    stringResource(R.string.chat_calls_empty),
                    Modifier.padding(16.dp),
                    color = WorkspaceSecondary,
                    style = WorkspaceBody,
                )
                else -> LazyColumn(Modifier.weight(1f)) {
                    items(calls, key = { it.id }) { call ->
                        TextButton({ onSelect(call) }, Modifier.fillMaxWidth().testTag("chatCallListItem"), enabled = !busy) {
                            Column(Modifier.fillMaxWidth()) {
                                Text(stringResource(R.string.chat_call_title), color = WorkspaceText)
                                call.date?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
                            }
                        }
                    }
                }
            }
            if (canCreate) {
                TextButton(onCreate, Modifier.testTag("chatCallCreate"), enabled = !busy) {
                    Text(stringResource(R.string.chat_call_create), color = WorkspaceAccent)
                }
            }
        } else {
            selected.date?.let { Text(it, Modifier.padding(16.dp), color = WorkspaceSecondary, style = WorkspaceCaption) }
            val label = when (selectedStatus) {
                WorkspaceCallStatusUi.Checking -> R.string.chat_call_checking
                WorkspaceCallStatusUi.Active -> R.string.chat_call_active
                WorkspaceCallStatusUi.Ended -> R.string.chat_call_ended
                WorkspaceCallStatusUi.Unavailable -> R.string.chat_call_check_failed
            }
            Text(
                stringResource(label),
                Modifier.padding(16.dp).semantics { liveRegion = LiveRegionMode.Polite },
                color = WorkspaceText,
            )
            if (selectedStatus == WorkspaceCallStatusUi.Active) {
                TextButton(onJoin, Modifier.testTag("chatCallJoin"), enabled = !busy) {
                    Text(stringResource(R.string.chat_call_join), color = WorkspaceAccent)
                }
            }
            if (selectedStatus == WorkspaceCallStatusUi.Unavailable) {
                TextButton(onRetry, Modifier.testTag("chatCallRetry"), enabled = !busy) {
                    Text(stringResource(R.string.chat_call_retry), color = WorkspaceAccent)
                }
            }
        }
        WorkspaceCallNotice(notice)
    }
}

@Composable
internal fun WorkspaceCallRoomScreen(
    phase: WorkspaceRoomPhase,
    microphone: Boolean,
    camera: Boolean,
    mediaBusy: Boolean,
    notice: Int?,
    onMicrophone: () -> Unit,
    onCamera: () -> Unit,
    onLeave: () -> Unit,
    video: @Composable (Modifier) -> Unit = {},
) {
    BackHandler(onBack = onLeave)
    Column(Modifier.fillMaxSize().background(WorkspaceBackground).testTag("chatCallRoom")) {
        WorkspaceCallHeading(R.string.chat_call_title, onLeave)
        val label = when (phase) {
            WorkspaceRoomPhase.Connecting -> R.string.chat_call_connecting
            WorkspaceRoomPhase.Connected -> R.string.chat_call_connected
            WorkspaceRoomPhase.Reconnecting -> R.string.chat_call_reconnecting
        }
        Text(
            stringResource(label),
            Modifier.padding(16.dp).semantics { liveRegion = LiveRegionMode.Polite },
            color = WorkspaceText,
            style = WorkspaceBody,
        )
        Box(Modifier.weight(1f).fillMaxWidth()) {
            if (phase != WorkspaceRoomPhase.Connecting) video(Modifier.fillMaxSize())
        }
        WorkspaceCallNotice(notice)
        Column(
            Modifier.fillMaxWidth().background(WorkspaceSurface).padding(8.dp),
            verticalArrangement = Arrangement.Center,
        ) {
            val connected = phase == WorkspaceRoomPhase.Connected
            TextButton(
                onMicrophone, Modifier.fillMaxWidth().testTag("chatCallMicrophone"),
                enabled = !mediaBusy && (connected || microphone),
            ) {
                Text(stringResource(if (microphone) R.string.chat_call_mic_off else R.string.chat_call_mic_on))
            }
            TextButton(
                onCamera, Modifier.fillMaxWidth().testTag("chatCallCamera"),
                enabled = !mediaBusy && (connected || camera),
            ) {
                Text(stringResource(if (camera) R.string.chat_call_camera_off else R.string.chat_call_camera_on))
            }
            TextButton(onLeave, Modifier.fillMaxWidth().testTag("chatCallLeave")) {
                Text(stringResource(R.string.chat_call_leave), color = WorkspaceError)
            }
        }
    }
}

@Composable
private fun WorkspaceCallHeading(title: Int, onBack: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).background(WorkspaceSurface),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        ChatBackButton(onBack)
        Text(stringResource(title), Modifier.semantics { heading() }, color = WorkspaceText, style = WorkspaceLabel)
    }
}

@Composable
private fun WorkspaceCallNotice(notice: Int?) {
    notice?.let {
        Text(
            stringResource(it),
            Modifier.padding(12.dp).semantics { liveRegion = LiveRegionMode.Polite },
            color = WorkspaceError,
            style = WorkspaceBody,
        )
    }
}
