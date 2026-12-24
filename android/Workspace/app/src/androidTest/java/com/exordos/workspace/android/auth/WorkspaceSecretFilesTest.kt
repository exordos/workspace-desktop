package com.exordos.workspace.android.auth

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.IOException
import java.nio.file.Files
import java.security.KeyStore
import java.util.UUID
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class WorkspaceSecretFilesTest {
    @Test
    fun storesUpdatesAndRemovesAccountSecrets() {
        withStore { store, _, _ ->
            assertNull(store.load("account-a"))
            store.save("account-a", "test-token")
            store.save("account-b", "test-token-for-another-account")
            assertEquals("test-token", store.load("account-a"))
            store.save("account-a", "replacement")
            assertEquals("replacement", store.load("account-a"))
            store.remove("account-a")
            assertNull(store.load("account-a"))
            assertEquals("test-token-for-another-account", store.load("account-b"))
        }
    }

    @Test
    fun keyLossDoesNotReplaceExistingSecretRecords() {
        withStore { store, keyStore, alias ->
            store.save("account-a", "test-token")
            keyStore.deleteEntry(alias)
            assertThrows(IOException::class.java) { store.load("account-a") }
            assertThrows(IOException::class.java) { store.save("account-a", "replacement") }
            assertThrows(IOException::class.java) { store.save("account-b", "second-token") }
            assertNull(store.load("account-b"))
        }
    }

    private fun withStore(test: (WorkspaceSecretFiles, KeyStore, String) -> Unit) {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "workspace-secret-test-").toFile()
        val alias = "workspace-test-${UUID.randomUUID()}"
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        try {
            test(WorkspaceSecretFiles(directory, alias), keyStore, alias)
        } finally {
            keyStore.deleteEntry(alias)
            directory.deleteRecursively()
        }
    }
}
