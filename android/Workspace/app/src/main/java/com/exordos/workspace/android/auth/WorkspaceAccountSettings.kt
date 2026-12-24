package com.exordos.workspace.android.auth

import androidx.annotation.StringRes
import androidx.compose.foundation.Image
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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R

internal data class WorkspaceAccountRow(
    val id: String,
    val generation: ULong,
    val title: String,
    val origin: String,
    val selected: Boolean,
    @param:StringRes val status: Int,
    @param:StringRes val action: Int?,
)

internal data class WorkspaceProfileDisplay(
    val name: String,
    val login: String?,
    val statusText: String? = null,
    @param:StringRes val presence: Int? = null,
    val avatar: ImageBitmap? = null,
    val hasAvatar: Boolean = false,
)

/** Показывает доступные входы и передаёт действия владельцу корневой навигации. */
@Composable
internal fun WorkspaceAccountSettings(
    accounts: List<WorkspaceAccountRow>,
    busy: Boolean,
    @StringRes error: Int?,
    onAccountClicked: (String, ULong) -> Unit,
    onAdd: () -> Unit,
    onLogout: (String, ULong) -> Unit,
    identity: WorkspaceProfileDisplay? = null,
    editingContent: (@Composable () -> Unit)? = null,
    maintenanceContent: (@Composable () -> Unit)? = null,
) {
    val selected = accounts.firstOrNull(WorkspaceAccountRow::selected)
    CompositionLocalProvider(LocalContentColor provides MaterialTheme.colorScheme.onSurface) {
        Column(
            modifier = Modifier.fillMaxSize().testTag("authAccountSettings")
                .verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            identity?.let {
                Text(
                    text = stringResource(R.string.auth_profile_title),
                    modifier = Modifier.semantics { heading() },
                    style = MaterialTheme.typography.titleLarge,
                )
                WorkspaceProfileHeader(it)
                editingContent?.invoke()
            }
            Text(
                text = stringResource(R.string.auth_accounts_title),
                modifier = Modifier.semantics { heading() },
                style = MaterialTheme.typography.titleLarge,
            )
            accounts.forEach { account ->
                WorkspaceAccountItem(account, busy, onAccountClicked)
            }
            TextButton(onClick = onAdd, enabled = !busy, modifier = Modifier.testTag("authAddAccount")) {
                Text(stringResource(R.string.auth_add_organization))
            }
            error?.let {
                Text(stringResource(it), color = MaterialTheme.colorScheme.error)
            }
            maintenanceContent?.invoke()
            selected?.let { account ->
                OutlinedButton(
                    onClick = { onLogout(account.id, account.generation) },
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth().testTag("authLogout"),
                    shape = RoundedCornerShape(8.dp),
                ) {
                    Text(stringResource(R.string.auth_logout))
                }
            }
        }
    }
}

@Composable
private fun WorkspaceProfileHeader(identity: WorkspaceProfileDisplay) {
    val initials = identity.name.trim().split(Regex("\\s+")).take(2)
        .mapNotNull { it.firstOrNull() }
        .joinToString("").uppercase()
    Row(
        modifier = Modifier.fillMaxWidth().padding(vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            modifier = Modifier.size(64.dp).clip(CircleShape).background(Color.White.copy(alpha = 0.12f)),
            contentAlignment = Alignment.Center,
        ) {
            if (identity.avatar == null) Text(initials, style = MaterialTheme.typography.titleMedium)
            else Image(
                identity.avatar,
                contentDescription = null,
                modifier = Modifier.fillMaxSize().testTag("authProfileAvatar"),
                contentScale = ContentScale.Crop,
            )
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(identity.name, modifier = Modifier.testTag("authProfileName"), style = MaterialTheme.typography.titleLarge)
            identity.login?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            val status = identity.statusText ?: identity.presence?.let { stringResource(it) }
            status?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }
}

@Composable
private fun WorkspaceAccountItem(
    account: WorkspaceAccountRow,
    busy: Boolean,
    onAccountClicked: (String, ULong) -> Unit,
) {
    val shape = RoundedCornerShape(8.dp)
    Row(
        modifier = Modifier.fillMaxWidth()
            .heightIn(min = 60.dp)
            .background(Color.White.copy(alpha = if (account.selected) 0.12f else 0.05f), shape)
            .clickable(enabled = account.action != null && !busy, role = Role.Button) {
                onAccountClicked(account.id, account.generation)
            }
            .testTag("authAccount-${account.id}")
            .padding(horizontal = 12.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(account.title, style = MaterialTheme.typography.bodyLarge)
            Text(
                text = account.origin,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        Text(
            text = stringResource(account.action ?: account.status),
            color = if (account.action == null) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.primary,
            style = MaterialTheme.typography.labelMedium,
        )
    }
}
