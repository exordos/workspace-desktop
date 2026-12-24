package com.exordos.workspace.android.chat

import androidx.compose.animation.core.animate
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.width
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceDivider
import kotlin.math.roundToInt

/** Выдвигает темы поверх каталога. Жест меняет позицию сразу, пружина доводит её до края. */
@Composable
internal fun ChatTopicDrawer(
    channel: ChatChannelState?,
    railWidth: Dp,
    onDismiss: () -> Unit,
    onOpenTopic: (ChatCatalogTarget.Topic) -> Unit,
    onRetry: () -> Unit,
    onManageTopic: ((ChatTopicRow, ChatTopicMenuAction) -> Unit)? = null,
) {
    val expanded = channel != null
    val dismiss by rememberUpdatedState(onDismiss)
    var lastChannel by remember { mutableStateOf(channel) }
    var openFraction by remember { mutableFloatStateOf(0f) }
    var dragging by remember { mutableStateOf(false) }
    val storedTopics = rememberSaveableStateHolder()
    SideEffect { if (channel != null) lastChannel = channel }
    LaunchedEffect(expanded, dragging) {
        if (!dragging) {
            animate(openFraction, if (expanded) 1f else 0f, animationSpec = spring(dampingRatio = 0.9f, stiffness = 400f)) { value, _ ->
                if (!dragging) openFraction = value.coerceIn(0f, 1f)
            }
        }
    }
    val visible = channel ?: lastChannel?.takeIf { openFraction > 0f } ?: return
    BoxWithConstraints(Modifier.fillMaxSize().clipToBounds()) {
        val slideWidth = maxWidth - railWidth
        val density = LocalDensity.current
        val railPx = with(density) { railWidth.toPx() }
        val travelPx = with(density) { slideWidth.toPx() }.coerceAtLeast(1f)
        val direction = if (LocalLayoutDirection.current == LayoutDirection.Ltr) 1 else -1
        Row(
            Modifier.fillMaxHeight().width(slideWidth)
                .offset { IntOffset((railPx + travelPx * (1f - openFraction)).roundToInt(), 0) }
                .background(WorkspaceBackground)
                .testTag("chatTopicDrawer")
                .then(if (expanded) Modifier.semantics { paneTitle = visible.title } else Modifier.clearAndSetSemantics {})
                .pointerInput(expanded, travelPx, direction) {
                    if (!expanded) return@pointerInput
                    try {
                        detectHorizontalDragGestures(
                            onDragStart = { dragging = true },
                            onDragCancel = { dragging = false },
                            onDragEnd = {
                                if (openFraction < 0.5f) dismiss()
                                dragging = false
                            },
                        ) { _, delta ->
                            openFraction = (openFraction - direction * delta / travelPx).coerceIn(0f, 1f)
                        }
                    } finally {
                        dragging = false
                    }
                },
        ) {
            VerticalDivider(color = WorkspaceDivider)
            storedTopics.SaveableStateProvider(visible.channelId) {
                ChatTopicList(
                    visible,
                    onOpenTopic.takeIf { expanded },
                    onRetry,
                    Modifier.weight(1f),
                    topPadding = 20.dp,
                    onManageTopic = onManageTopic.takeIf { expanded },
                )
            }
        }
    }
}
