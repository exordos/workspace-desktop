package com.exordos.workspace.android.chat

import android.Manifest
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import com.exordos.workspace.android.R
import com.exordos.workspace.android.captureNextFixture
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceFeatureColorScheme
import com.exordos.workspace.android.shell.WorkspaceText
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class WorkspaceCallsTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun historyCardOpensStatusBeforeExplicitJoin() {
        val source = FakeCallSource()
        val room = FakeRoom()
        compose.setContent {
            var open by remember { mutableStateOf(false) }
            MaterialTheme(colorScheme = WorkspaceFeatureColorScheme) {
                if (open) {
                    ConnectedWorkspaceCalls(
                        source, knownCall = item, isCurrent = { true },
                        creationId = { "creation" }, clearCreation = {}, onBack = { open = false },
                        createRoom = { room },
                    )
                } else {
                    ChatConversationScreen(
                        ChatConversationState(
                            title = "Команда проекта",
                            subtitle = "Синхронизация",
                            status = ChatCatalogStatus.Ready,
                            newestFirst = listOf(
                                ChatHistoryRow.Message("call-card", null, "", "14:20", false, callId = item.id),
                                ChatHistoryRow.Message("text", null, "Обсудим итоги спринта", "14:18", true),
                            ),
                            draft = "",
                            canSend = false,
                        ),
                        onBack = {},
                        onDraftChanged = {},
                        onSend = {},
                        onRetry = {},
                        modifier = Modifier.background(WorkspaceBackground),
                        onCalls = { open = true },
                        onCall = { open = true },
                        callStatuses = mapOf(item.id to WorkspaceCallStatusUi.Active),
                    )
                }
            }
        }
        compose.onNodeWithTag("chatCallCard").assertIsDisplayed()
        compose.captureNextFixture("chatConversation", "and-calls-history")
        compose.onNodeWithTag("chatCallCard").performClick()
        compose.onNodeWithTag("chatCallJoin").assertIsDisplayed()
        compose.captureNextFixture("chatCalls", "and-calls-status")
        compose.runOnIdle { assertEquals(0, source.joins) }
        compose.onNodeWithTag("chatCallJoin").performClick()
        compose.onNodeWithTag("chatCallRoom").assertIsDisplayed()
        compose.captureNextFixture("chatCallRoom", "and-calls-room")
    }

    @Test
    fun joiningStartsMutedAndEnablesEachDeviceOnlyAfterItsOwnAction() {
        val source = FakeCallSource()
        val room = FakeRoom()
        val permissions = mutableListOf<String>()
        show(source, room, permission = { permissions += it; true })
        compose.onNodeWithTag("chatCallJoin").performClick()
        compose.onNodeWithTag("chatCallRoom").assertIsDisplayed()
        compose.runOnIdle {
            assertEquals(1, source.joins)
            assertTrue(room.commands.isEmpty())
            assertTrue(permissions.isEmpty())
        }
        compose.onNodeWithTag("chatCallMicrophone").performClick()
        compose.onNodeWithTag("chatCallCamera").performClick()
        compose.runOnIdle {
            assertEquals(listOf(Manifest.permission.RECORD_AUDIO, Manifest.permission.CAMERA), permissions)
            assertEquals(listOf(WorkspaceCallDevice.Microphone to true, WorkspaceCallDevice.Camera to true), room.commands)
        }
        compose.onNodeWithTag("chatCallLeave").performClick()
        compose.waitUntil(5_000) { source.access.closed.isCompleted }
        compose.runOnIdle {
            assertTrue(room.revoked)
            assertEquals(1, source.access.leaves)
            assertEquals(1, source.access.stops)
        }
        compose.onNodeWithTag("chatCallRoom").assertDoesNotExist()
    }

    @Test
    fun reconnectDisablesBothDevicesAndNeverEnablesThemAgain() {
        val source = FakeCallSource()
        val room = FakeRoom()
        show(source, room, permission = { true })
        compose.onNodeWithTag("chatCallJoin").performClick()
        compose.onNodeWithTag("chatCallMicrophone").performClick()
        compose.onNodeWithTag("chatCallCamera").performClick()
        compose.runOnIdle { room.connection.value = WorkspaceRoomState(WorkspaceRoomConnection.Reconnecting, 1) }
        compose.onNodeWithTag("chatCallMicrophone").assertIsNotEnabled()
        compose.onNodeWithTag("chatCallCamera").assertIsNotEnabled()
        compose.runOnIdle {
            assertEquals(
                listOf(
                    WorkspaceCallDevice.Microphone to true, WorkspaceCallDevice.Camera to true,
                    WorkspaceCallDevice.Microphone to false, WorkspaceCallDevice.Camera to false,
                ),
                room.commands,
            )
            room.connection.value = WorkspaceRoomState(WorkspaceRoomConnection.Connected, 1)
        }
        compose.waitForIdle()
        compose.runOnIdle { assertEquals(4, room.commands.size) }
    }

    @Test
    fun reconnectRevokesRoomIfCaptureCannotBeConfirmedStopped() {
        val source = FakeCallSource()
        val room = FakeRoom()
        show(source, room, permission = { true })
        compose.onNodeWithTag("chatCallJoin").performClick()
        compose.onNodeWithTag("chatCallMicrophone").performClick()
        compose.runOnIdle {
            room.failToDisable = true
            room.connection.value = WorkspaceRoomState(WorkspaceRoomConnection.Reconnecting, 1)
        }
        compose.waitUntil(5_000) { source.access.closed.isCompleted }
        compose.onNodeWithTag("chatCallRoom").assertDoesNotExist()
        compose.runOnIdle { assertTrue(room.revoked) }
    }

    @Test
    fun visibleCardRetriesTemporaryFailureAndEndsWithoutJoinAction() {
        val source = FakeCallSource().apply { nextStatus = WorkspaceCallStatusUi.Unavailable }
        compose.setContent {
            val checks = remember { WorkspaceCallCardChecks() }
            checks.Observe(source, listOf(item.id), enabled = true, isCurrent = { true })
            WorkspaceCallCard(
                time = item.date, status = checks.statuses[item.id] ?: WorkspaceCallStatusUi.Checking,
                onOpen = { error("ended calls cannot open") }, onRetry = { checks.retry(item.id) },
            )
        }
        compose.onNodeWithTag("chatCallCard").assertHasClickAction()
        compose.runOnIdle { source.nextStatus = WorkspaceCallStatusUi.Ended }
        compose.onNodeWithTag("chatCallCard").performClick()
        val ended = compose.activity.getString(R.string.chat_call_ended)
        compose.onNodeWithText(ended).assertIsDisplayed()
        compose.runOnIdle { assertEquals(2, source.checks) }
    }

    @Test
    fun immediateReconnectionDoesNotHideTheRequirementToStopCapture() {
        val source = FakeCallSource()
        val room = FakeRoom()
        show(source, room, permission = { true })
        compose.onNodeWithTag("chatCallJoin").performClick()
        compose.onNodeWithTag("chatCallCamera").performClick()
        compose.runOnIdle {
            room.connection.value = WorkspaceRoomState(WorkspaceRoomConnection.Reconnecting, 1)
            room.connection.value = WorkspaceRoomState(WorkspaceRoomConnection.Connected, 1)
        }
        compose.waitForIdle()
        compose.runOnIdle {
            assertEquals(
                listOf(
                    WorkspaceCallDevice.Camera to true,
                    WorkspaceCallDevice.Microphone to false, WorkspaceCallDevice.Camera to false,
                ),
                room.commands,
            )
        }
    }

    @Test
    fun visibleActiveCardIsRefreshedButAnEndedCardStaysCached() {
        val source = FakeCallSource()
        val tick = CompletableDeferred<Unit>()
        val terminal = WorkspaceCallListItem("ended", "14:30")
        val statuses = WorkspaceCallCardChecks(waitForActiveRefresh = { tick.await() })
        source.statusById[terminal.id] = WorkspaceCallStatusUi.Ended
        compose.setContent {
            statuses.Observe(source, listOf(item.id, terminal.id), enabled = true, isCurrent = { true })
            WorkspaceCallCard(
                item.date, statuses.statuses[item.id] ?: WorkspaceCallStatusUi.Checking,
                onOpen = {}, onRetry = {},
            )
        }
        compose.onNodeWithTag("chatCallCard").assertHasClickAction()
        compose.runOnIdle {
            source.statusById[item.id] = WorkspaceCallStatusUi.Ended
            tick.complete(Unit)
        }
        compose.onNodeWithText(compose.activity.getString(R.string.chat_call_ended)).assertIsDisplayed()
        compose.runOnIdle { assertEquals(listOf(item.id, terminal.id, item.id), source.checkedIds) }
    }

    @Test
    fun endedCallHasNoJoinAndTemporaryErrorAllowsStatusRetry() {
        val source = FakeCallSource()
        val room = FakeRoom()
        source.nextStatus = WorkspaceCallStatusUi.Unavailable
        show(source, room)
        compose.onNodeWithTag("chatCallJoin").assertDoesNotExist()
        compose.runOnIdle { source.nextStatus = WorkspaceCallStatusUi.Ended }
        compose.onNodeWithTag("chatCallRetry").performClick()
        compose.onNodeWithTag("chatCallJoin").assertDoesNotExist()
        compose.runOnIdle {
            assertEquals(2, source.checks)
            assertEquals(0, source.joins)
            assertTrue(room.commands.isEmpty())
        }
    }

    @Test
    fun deniedAndLatePermissionResultsNeverEnableCapture() {
        val source = FakeCallSource()
        val room = FakeRoom()
        val requested = mutableListOf<String>()
        var permissionResult: (Boolean) -> Unit = { error("permission was not requested") }
        compose.setContent {
            MaterialTheme {
                ConnectedWorkspaceCalls(
                    source, knownCall = item, isCurrent = { true },
                    creationId = { "creation" }, clearCreation = {}, onBack = {},
                    createRoom = { room }, permissionGranted = { false },
                    permissionRequest = { permission, result -> requested += permission; permissionResult = result },
                )
            }
        }
        compose.onNodeWithTag("chatCallJoin").performClick()
        compose.onNodeWithTag("chatCallCamera").performClick()
        compose.runOnIdle {
            assertEquals(listOf(Manifest.permission.CAMERA), requested)
            permissionResult(false)
            assertTrue(room.commands.isEmpty())
        }
        compose.onNodeWithTag("chatCallMicrophone").performClick()
        compose.onNodeWithTag("chatCallLeave").performClick()
        compose.runOnIdle {
            permissionResult(true)
            assertEquals(listOf(Manifest.permission.CAMERA, Manifest.permission.RECORD_AUDIO), requested)
            assertTrue(room.commands.isEmpty())
        }
    }

    @Test
    fun retryCreationUsesSameIdAndNeverJoinsAutomatically() {
        val source = FakeCallSource()
        val room = FakeRoom()
        val ids = mutableListOf<String>()
        compose.setContent {
            MaterialTheme {
                ConnectedWorkspaceCalls(
                    source, knownCall = null, isCurrent = { true },
                    creationId = { "retained-creation" }, clearCreation = { ids += it }, onBack = {},
                    createRoom = { room },
                )
            }
        }
        compose.onNodeWithTag("chatCallCreate").performClick()
        compose.onNodeWithTag("chatCallCreate").performClick()
        compose.onNodeWithTag("chatCallJoin").assertIsDisplayed()
        compose.runOnIdle {
            assertEquals(listOf("retained-creation", "retained-creation"), source.creates)
            assertEquals(listOf("retained-creation"), ids)
            assertEquals(0, source.joins)
        }
    }

    @Test
    fun routeDisposalRevokesRoomAndStopsLateGrant() {
        val source = FakeCallSource()
        val room = FakeRoom()
        val visible = mutableStateOf(true)
        val gate = CompletableDeferred<Unit>()
        source.delayedJoin = gate
        compose.setContent {
            MaterialTheme {
                if (visible.value) {
                    ConnectedWorkspaceCalls(
                        source, knownCall = item, isCurrent = { visible.value },
                        creationId = { "creation" }, clearCreation = {}, onBack = {},
                        createRoom = { room },
                    )
                }
            }
        }
        compose.onNodeWithTag("chatCallJoin").performClick()
        compose.onNodeWithTag("chatCallRoom").assertIsDisplayed()
        compose.runOnIdle { visible.value = false }
        compose.waitForIdle()
        compose.runOnIdle {
            assertTrue(room.revoked)
            assertTrue(room.commands.isEmpty())
            gate.complete(Unit)
        }
        compose.waitUntil(5_000) { source.access.closed.isCompleted }
        compose.runOnIdle {
            assertEquals(0, source.access.leaves)
            assertEquals(1, source.access.stops)
        }
        compose.onNodeWithTag("chatCallRoom").assertDoesNotExist()
    }

    private fun show(source: FakeCallSource, room: FakeRoom, permission: ((String) -> Boolean)? = null) {
        compose.setContent {
            MaterialTheme {
                ConnectedWorkspaceCalls(
                    source, knownCall = item, isCurrent = { true },
                    creationId = { "creation" }, clearCreation = {}, onBack = {},
                    createRoom = { room }, permissionGranted = permission,
                )
            }
        }
    }

    private class FakeRoom : WorkspaceCallRoom {
        override val connection = MutableStateFlow(WorkspaceRoomState(WorkspaceRoomConnection.Connecting))
        val commands = mutableListOf<Pair<WorkspaceCallDevice, Boolean>>()
        var revoked = false
        var failToDisable = false
        override fun revoke() { revoked = true }
        override suspend fun setDevice(device: WorkspaceCallDevice, enabled: Boolean): Boolean {
            commands += device to enabled
            return enabled || !failToDisable
        }
        @Composable
        override fun Video(modifier: Modifier) {
            androidx.compose.foundation.layout.Box(modifier, contentAlignment = androidx.compose.ui.Alignment.Center) {
                Text(stringResource(R.string.chat_call_self), color = WorkspaceText)
            }
        }
    }

    private class FakeAccess : WorkspaceCallAccess {
        var leaves = 0
        var stops = 0
        val closed = CompletableDeferred<Unit>()
        override suspend fun leave() { leaves++ }
        override fun stop() { stops++ }
        override fun close() { closed.complete(Unit) }
    }

    private class FakeCallSource : WorkspaceCallsSource {
        var nextStatus = WorkspaceCallStatusUi.Active
        val statusById = mutableMapOf<String, WorkspaceCallStatusUi>()
        val checkedIds = mutableListOf<String>()
        var checks = 0
        var joins = 0
        var delayedJoin: CompletableDeferred<Unit>? = null
        val creates = mutableListOf<String>()
        val access = FakeAccess()

        override suspend fun list() = listOf(item)
        override suspend fun check(id: String): WorkspaceCallStatusUi {
            checks++
            checkedIds += id
            return statusById[id] ?: nextStatus
        }
        override suspend fun create(id: String): WorkspaceCallListItem {
            creates += id
            if (creates.size == 1) error("fixture temporary write error")
            return WorkspaceCallListItem(id, null)
        }
        override suspend fun join(id: String, room: WorkspaceCallRoom): WorkspaceCallAccess {
            joins++
            delayedJoin?.await()
            (room as FakeRoom).connection.value = WorkspaceRoomState(WorkspaceRoomConnection.Connected)
            return access
        }
    }

    private companion object {
        val item = WorkspaceCallListItem("fixture-call", "14:20")
    }
}
