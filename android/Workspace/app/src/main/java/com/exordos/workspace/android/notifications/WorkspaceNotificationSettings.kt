package com.exordos.workspace.android.notifications

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.exordos.workspace.android.R

internal const val WorkspaceMessageChannelId = "workspace_messages"

internal enum class WorkspaceNotificationPermission { RuntimeRequired, Disabled, Allowed }

internal fun notificationPermission(
    requiresRuntimePermission: Boolean,
    runtimeGranted: Boolean,
    notificationsEnabled: Boolean,
    channelEnabled: Boolean,
): WorkspaceNotificationPermission = when {
    requiresRuntimePermission && !runtimeGranted -> WorkspaceNotificationPermission.RuntimeRequired
    !notificationsEnabled || !channelEnabled -> WorkspaceNotificationPermission.Disabled
    else -> WorkspaceNotificationPermission.Allowed
}

/** Управляет только локальным разрешением Android и каналом приложения. */
internal class WorkspaceNotificationPlatform(context: Context) {
    private val app = context.applicationContext
    private val manager = app.getSystemService(NotificationManager::class.java)

    fun permission(): WorkspaceNotificationPermission = notificationPermission(
        requiresRuntimePermission = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU,
        runtimeGranted = app.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED,
        notificationsEnabled = manager?.areNotificationsEnabled() == true,
        channelEnabled = manager?.getNotificationChannel(WorkspaceMessageChannelId)?.importance != NotificationManager.IMPORTANCE_NONE,
    )

    fun createChannel() {
        manager?.createNotificationChannel(
            NotificationChannel(WorkspaceMessageChannelId, app.getString(R.string.workspace_notification_channel), NotificationManager.IMPORTANCE_DEFAULT)
        )
    }

    fun settingsIntent(): Intent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
        .putExtra(Settings.EXTRA_APP_PACKAGE, app.packageName)
}

/** Объясняет локальное состояние разрешения и запускает действие по запросу пользователя. */
@Composable
internal fun WorkspaceNotificationSettings() {
    val context = LocalContext.current
    val platform = remember(context.applicationContext) { WorkspaceNotificationPlatform(context) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var permission by remember(platform) { mutableStateOf(platform.permission()) }
    var settingsUnavailable by remember { mutableStateOf(false) }
    val request = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) platform.createChannel()
        permission = platform.permission()
    }
    DisposableEffect(lifecycle, platform) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) permission = platform.permission()
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }

    Column(Modifier.fillMaxWidth().testTag("workspaceNotificationSettings"), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(stringResource(R.string.workspace_notification_title), style = MaterialTheme.typography.titleSmall)
        Text(
            stringResource(
                if (permission == WorkspaceNotificationPermission.Allowed) R.string.workspace_notification_allowed
                else R.string.workspace_notification_not_allowed,
            ),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(stringResource(R.string.workspace_notification_transport_unavailable), color = MaterialTheme.colorScheme.onSurfaceVariant)
        if (permission == WorkspaceNotificationPermission.RuntimeRequired) {
            TextButton(onClick = { request.launch(Manifest.permission.POST_NOTIFICATIONS) }) {
                Text(stringResource(R.string.workspace_notification_request))
            }
        }
        TextButton(onClick = {
            settingsUnavailable = try {
                platform.createChannel()
                context.startActivity(platform.settingsIntent())
                false
            } catch (_: ActivityNotFoundException) {
                true
            } catch (_: SecurityException) {
                true
            }
        }) { Text(stringResource(R.string.workspace_notification_open_settings)) }
        if (settingsUnavailable) Text(stringResource(R.string.workspace_notification_settings_unavailable))
    }
}
