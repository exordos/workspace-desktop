package com.exordos.workspace.android.auth

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.WorkspaceTls
import java.io.File
import java.nio.file.Files
import java.security.KeyStore
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.SessionException
import uniffi.workspace_android.openProfile

@RunWith(AndroidJUnit4::class)
class WorkspaceProfileStartupTest {
    @Test
    fun opensAndRestoresAnIsolatedProfileTwiceThroughUniFfi() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "workspace-profile-test-").toFile()
        val alias = "workspace-startup-test-${UUID.randomUUID()}"
        val secrets = WorkspaceProtectedStore(WorkspaceSecretFiles(File(directory, "secrets"), alias))
        assertTrue(WorkspaceTls.isAvailable(context))

        try {
            val path = File(directory, "profile").absolutePath
            var accepted = false
            launch {
                val requester = checkNotNull(coroutineContext[Job])
                acquireAuthHandle(
                    acquire = { openProfile(path, secrets).also { requester.cancel() } },
                    release = ::releaseWorkspaceProfile,
                    accept = { accepted = true },
                )
            }.join()
            assertTrue(!accepted)
            repeat(2) {
                val profile = openProfile(File(directory, "profile").absolutePath, secrets)
                val subscription = profile.subscribeToSessions()
                try {
                    assertNull(readPreferredAccount { throw SessionException.Storage() })
                    profile.restore()
                    val sessions = withTimeout(5_000) { subscription.next() }
                    assertTrue(sessions?.isEmpty() == true)
                    assertNull(profile.preferredAccount())
                } finally {
                    subscription.stop()
                    subscription.close()
                    try {
                        profile.shutdown()
                    } finally {
                        profile.close()
                    }
                }
            }
        } finally {
            KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(alias)
            directory.deleteRecursively()
        }
    }

    @Test
    fun cancelledReadyAttemptIsRevokedByItsExactId() = runBlocking {
        val revoked = mutableListOf<ULong>()
        val accepted = mutableListOf<ULong>()
        launch {
            val requester = checkNotNull(coroutineContext[Job])
            acquireAuthHandle(
                acquire = { 41uL.also { requester.cancel() } },
                release = { revoked.add(it) },
                accept = { accepted.add(it) },
            )
        }.join()
        acquireAuthHandle(
            acquire = { 42uL },
            release = { revoked.add(it) },
            accept = { accepted.add(it) },
        )
        assertEquals(listOf(41uL), revoked)
        assertEquals(listOf(42uL), accepted)
    }

    @Test
    fun closingProfileBeforeLateAttemptDoesNotReplaceCancellation() = runBlocking {
        val oldProfile = Any()
        var openProfile: Any? = oldProfile
        var observed: Throwable? = null
        launch {
            val requester = checkNotNull(coroutineContext[Job])
            observed = runCatching {
                acquireAuthHandle(
                    acquire = {
                        openProfile = null
                        requester.cancel()
                        41uL
                    },
                    release = { id ->
                        cancelLoginIfOpen(openProfile, oldProfile, id) { error("Wrapper is closed") }
                    },
                    accept = { error("Cancelled attempt reached the screen") },
                )
            }.exceptionOrNull()
        }.join()
        assertTrue(observed is CancellationException)

        var revoked: ULong? = null
        val reopened = Any()
        cancelLoginIfOpen(reopened, oldProfile, 41uL) { error("Attempt belongs to the old profile") }
        cancelLoginIfOpen(reopened, reopened, 42uL) { revoked = it }
        assertEquals(42uL, revoked)
    }
}
