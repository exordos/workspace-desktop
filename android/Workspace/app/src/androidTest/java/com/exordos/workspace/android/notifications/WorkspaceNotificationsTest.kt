package com.exordos.workspace.android.notifications

import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.SystemClock
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.MainActivity
import com.exordos.workspace.android.WorkspaceTls
import kotlinx.coroutines.runBlocking
import com.exordos.workspace.android.auth.WorkspaceLinkRequest
import java.io.File
import java.nio.file.Files
import java.util.UUID
import java.util.concurrent.atomic.AtomicReference
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.AndroidPushDelivery
import uniffi.workspace_android.AndroidPushException
import uniffi.workspace_android.AndroidSecretStore
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SessionSnapshot
import uniffi.workspace_android.SessionStatus
import uniffi.workspace_android.openProfile

@RunWith(AndroidJUnit4::class)
class WorkspaceNotificationsTest {
    private val context: Context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val owner = OwnerContext("fixture-owner", "https://organization.example.test", "org", "project", "user")
    private val target = WorkspaceNotificationTarget(owner, "fixture-login-instance", "ew://open/org/org/project/project/stream/stream/topic/topic")

    @Test
    fun checksAndroidPermissionAndChannelIndependently() {
        assertEquals(WorkspaceNotificationPermission.RuntimeRequired, notificationPermission(true, false, false, true))
        assertEquals(WorkspaceNotificationPermission.Disabled, notificationPermission(true, true, true, false))
        assertEquals(WorkspaceNotificationPermission.Disabled, notificationPermission(false, false, false, true))
        assertEquals(WorkspaceNotificationPermission.Allowed, notificationPermission(false, false, true, true))
        assertEquals(WorkspaceNotificationPermission.Allowed, notificationPermission(true, true, true, true))
    }

    @Test
    fun createsStableAndroidChannelWithoutPostingABanner() {
        val manager = requireNotNull(context.getSystemService(NotificationManager::class.java))
        val platform = WorkspaceNotificationPlatform(context)
        val existing = manager.getNotificationChannel(WorkspaceMessageChannelId)
        try {
            platform.createChannel()
            val first = requireNotNull(manager.getNotificationChannel(WorkspaceMessageChannelId))
            platform.createChannel()
            val second = requireNotNull(manager.getNotificationChannel(WorkspaceMessageChannelId))
            assertEquals(WorkspaceMessageChannelId, second.id)
            assertEquals(first.importance, second.importance)
        } finally {
            if (existing == null) manager.deleteNotificationChannel(WorkspaceMessageChannelId)
        }
    }

    @Test
    fun coldStoreReadsTheSameScopedTargetAndRejectsAnUnissuedOrRepeatedTap() = withStore { directory, store ->
        val intent = store.prepare(target)
        val forged = Intent(intent).setData(
            Uri.parse("workspace-notification://open/${UUID.randomUUID()}"),
        )
        assertNull(store.take(forged))
        val reopened = WorkspaceNotificationTaps(context, directory)
        assertEquals(target, reopened.take(intent))
        assertNull(store.take(intent))
    }

    @Test
    fun selectsOnlyTheOriginalOwnerAndRemovesAllItsStoredLoginsOnLogout() = withStore { _, store ->
        val request = WorkspaceLinkRequest(1, target.address, target)
        val valid = SessionSnapshot(owner, 7uL, SessionStatus.ACTIVE, null)
        assertTrue(request.canResolveWith(valid))
        assertTrue(request.canResolveWith(valid.copy(generation = 8uL)))
        assertFalse(request.canResolveWith(valid.copy(status = SessionStatus.REAUTHENTICATION_REQUIRED)))
        val other = owner.copy(accountId = "fixture-other")
        assertFalse(request.canResolveWith(valid.copy(owner = other)))
        val firstTap = store.prepare(target)
        val previousTap = store.prepare(target.copy(loginInstanceId = "previous-login-instance"))
        val otherTarget = target.copy(owner = other)
        val otherTap = store.prepare(otherTarget)
        store.revoke(owner)
        assertNull(store.take(firstTap))
        assertNull(store.take(previousTap))
        assertEquals(otherTarget, store.take(otherTap))
    }

    @Test
    fun mainActivityConsumesLocalTapThroughColdAndWarmIntents() {
        val directory = File(context.noBackupFilesDir, WorkspaceNotificationTapDirectory)
        val store = WorkspaceNotificationTaps(context)
        val cold = store.prepare(target)
        val coldFile = File(directory, requireNotNull(cold.data?.lastPathSegment))
        try {
            ActivityScenario.launch<MainActivity>(cold).use { scenario ->
                awaitConsumed(coldFile)
                val current = AtomicReference<MainActivity>()
                scenario.onActivity { current.set(it) }
                val existing = directory.listFiles().orEmpty().toSet()
                val warm = store.pendingIntent(target)
                val newFile = (directory.listFiles().orEmpty().toSet() - existing).single()
                try {
                    warm.send()
                    awaitConsumed(newFile)
                    scenario.onActivity { assertSame(current.get(), it) }
                } finally {
                    warm.cancel()
                    newFile.delete()
                }
            }
        } finally {
            coldFile.delete()
        }
    }

    @Test
    fun isolatedNativeLifecycleReturnsStaleSessionWithoutAnAccountOrProvider() = runBlocking {
        assertTrue(WorkspaceTls.isAvailable(context))
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "workspace-push-test-").toFile()
        val store = object : AndroidSecretStore {
            override fun load(key: String): String? = null
            override fun save(key: String, value: String) = Unit
            override fun remove(key: String) = Unit
        }
        try {
            val profile = openProfile(directory.absolutePath, store)
            try {
                profile.attachPushLifecycle(store)
                val result = runCatching {
                    profile.reconcileAndroidPush(owner, 7uL, context.packageName, AndroidPushDelivery.ProviderUnavailable)
                }
                assertTrue(result.exceptionOrNull() is AndroidPushException.StaleSession)
                val unconfirmed = runCatching { profile.captureAndroidNotificationLogin(owner, 7uL) }
                assertTrue(unconfirmed.exceptionOrNull() is SectionReadException.StaleSession)
            } finally {
                try { profile.shutdown() } finally { profile.close() }
            }
        } finally {
            directory.deleteRecursively()
        }
    }

    private fun awaitConsumed(file: File) {
        val deadline = SystemClock.elapsedRealtime() + 10_000
        while (file.exists() && SystemClock.elapsedRealtime() < deadline) SystemClock.sleep(25)
        assertFalse("The activity did not consume the local tap", file.exists())
    }

    private fun withStore(test: (File, WorkspaceNotificationTaps) -> Unit) {
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "workspace-tap-test-").toFile()
        try {
            test(directory, WorkspaceNotificationTaps(context, directory))
        } finally {
            directory.deleteRecursively()
        }
    }
}
