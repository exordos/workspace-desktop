package com.exordos.workspace.android.chat

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.SectionRead
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceError
import com.exordos.workspace.android.shell.WorkspaceSearchField
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceSectionHeader
import com.exordos.workspace.android.shell.WorkspaceSectionProblem
import com.exordos.workspace.android.shell.WorkspaceSurface
import com.exordos.workspace.android.shell.WorkspaceText
import com.exordos.workspace.android.shell.messageResource
import com.exordos.workspace.android.shell.readWorkspaceSection
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import uniffi.workspace_android.DirectChatPeer
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile
import uniffi.workspace_android.chatCatalogMatches

/** Передаёт Core подтверждённый выбор собеседника и оставляет повтор команды за пользователем. */
@Composable
internal fun ConnectedDirectChatPicker(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    onOpen: (String, String) -> Unit,
    onBack: () -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    var query by remember { mutableStateOf("") }
    var opening by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf<Int?>(null) }
    val scope = rememberCoroutineScope()
    val directory by produceState<SectionRead<List<DirectChatPeer>>>(SectionRead.Loading, profile, owner, generation, attempt) {
        value = SectionRead.Loading
        value = readWorkspaceSection { profile.loadDirectChatPeers(owner, generation) }
    }

    when (val state = directory) {
        is SectionRead.Failed -> WorkspaceSectionProblem(
            R.string.chat_catalog_create, state.problem, onRetry = { attempt++ }, onBack = onBack,
        )
        else -> {
            val rows = (state as? SectionRead.Data)?.value.orEmpty()
            val visible = remember(rows, query) {
                rows.filter { chatCatalogMatches(query, it.name) || it.email?.let { email -> chatCatalogMatches(query, email) } == true }
            }
            DirectChatPicker(
                query = query,
                peers = visible,
                loading = state == SectionRead.Loading || opening,
                error = failure?.let { stringResource(it) },
                onQuery = { query = it },
                onPeer = { peer ->
                    if (!opening) {
                        opening = true
                        failure = null
                        scope.launch {
                            try {
                                val id = profile.openOrCreateDirectChat(owner, generation, peer.id)
                                ensureActive()
                                onOpen(id, peer.name)
                            } catch (issue: SectionWriteException) {
                                ensureActive()
                                failure = issue.messageResource()
                            } finally {
                                opening = false
                            }
                        }
                    }
                },
                onBack = onBack,
            )
        }
    }
}

@Composable
internal fun DirectChatPicker(
    query: String,
    peers: List<DirectChatPeer>,
    loading: Boolean,
    error: String?,
    onQuery: (String) -> Unit,
    onPeer: (DirectChatPeer) -> Unit,
    onBack: () -> Unit,
) {
    BackHandler(onBack = onBack)
    Column(Modifier.fillMaxSize().testTag("chatDirectPicker")) {
        WorkspaceSectionHeader(stringResource(R.string.chat_catalog_create), leading = { ChatBackButton(onBack) })
        WorkspaceSearchField(query, onQuery, stringResource(R.string.chat_peer_search), Modifier.padding(horizontal = 12.dp).testTag("chatPeerSearch"))
        if (loading) CircularProgressIndicator(Modifier.padding(12.dp))
        error?.let { Text(it, Modifier.padding(12.dp), color = WorkspaceError, style = WorkspaceBody) }
        if (!loading && peers.isEmpty()) {
            Text(stringResource(R.string.chat_peer_empty), Modifier.padding(12.dp), color = WorkspaceSecondary, style = WorkspaceBody)
        }
        LazyColumn(Modifier.fillMaxWidth().padding(horizontal = 12.dp)) {
            items(peers, key = { it.id }) { peer ->
                TextButton(
                    onClick = { onPeer(peer) },
                    enabled = !loading,
                    modifier = Modifier.fillMaxWidth().heightIn(min = 60.dp).testTag("chatPeer-${peer.id}"),
                ) {
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(
                            Modifier.size(40.dp).clip(CircleShape).background(WorkspaceSurface),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(peer.name.firstOrNull()?.uppercase().orEmpty(), color = WorkspaceText, style = WorkspaceBody)
                        }
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text(peer.name, color = WorkspaceText, style = WorkspaceBody)
                            peer.email?.let { Text(it, color = WorkspaceSecondary, style = WorkspaceCaption) }
                        }
                    }
                }
            }
        }
    }
}
