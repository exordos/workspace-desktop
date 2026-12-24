package com.exordos.workspace.android.auth

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.file.Files
import java.security.KeyStore
import java.security.MessageDigest
import java.util.UUID
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.SecretStoreException

@RunWith(AndroidJUnit4::class)
class WorkspaceProtectedChatRecordsTest {
    @Test
    fun roundTripsBinaryRecordsInAnAreaSeparateFromAuthSecrets() {
        withStores { _, auth, chat, _, _ ->
            val bytes = byteArrayOf(0, -1, -128, 1)
            assertNull(chat.read("shared-slot"))
            auth.save("shared-slot", "fixture auth")
            val transferred = bytes.copyOf()
            chat.write("shared-slot", transferred)
            assertArrayEquals(ByteArray(bytes.size), transferred)
            assertEquals("fixture auth", auth.load("shared-slot"))
            assertArrayEquals(bytes, chat.read("shared-slot"))
            chat.write("second-slot", byteArrayOf(3, -2))
            assertArrayEquals(bytes, chat.read("shared-slot"))
            assertNull(auth.load("second-slot"))
        }
    }

    @Test
    fun missingKeyDoesNotReplaceAnyChatRecordOrAffectAuth() {
        withStores { directory, auth, chat, keyStore, alias ->
            val binary = byteArrayOf(-17, 0, 9)
            chat.write("record", binary)
            auth.save("record", "same slot in Auth")
            val file = File(directory, fileName("record"))
            val original = file.readBytes()
            keyStore.deleteEntry(alias)
            assertThrows(SecretStoreException.Unavailable::class.java) { chat.read("record") }
            assertThrows(SecretStoreException.Unavailable::class.java) { chat.write("record", byteArrayOf(8)) }
            assertThrows(SecretStoreException.Unavailable::class.java) { chat.write("another", byteArrayOf(8)) }
            assertNull(chat.read("truly-absent"))
            assertArrayEquals(original, file.readBytes())
            assertEquals("same slot in Auth", auth.load("record"))
        }
    }

    @Test
    fun anUnfinishedFirstWriteIsAnErrorInsteadOfAnAbsentKey() {
        withStores { directory, _, chat, _, _ ->
            val file = File(directory, "${fileName("record")}.new")
            file.writeBytes(byteArrayOf(1, 2, 3))
            assertThrows(SecretStoreException.Unavailable::class.java) { chat.read("record") }
            assertThrows(SecretStoreException.Unavailable::class.java) { chat.write("record", byteArrayOf(4)) }
            assertArrayEquals(byteArrayOf(1, 2, 3), file.readBytes())
        }
    }

    private fun withStores(test: (File, WorkspaceProtectedStore, WorkspaceProtectedChatRecords, KeyStore, String) -> Unit) {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val root = Files.createTempDirectory(context.noBackupFilesDir.toPath(), "workspace-chat-key-test-").toFile()
        val authDirectory = File(root, "auth").apply { mkdir() }
        val chatDirectory = File(root, "chat").apply { mkdir() }
        val authAlias = "workspace-auth-test-${UUID.randomUUID()}"
        val chatAlias = "workspace-chat-key-test-${UUID.randomUUID()}"
        val auth = WorkspaceProtectedStore(WorkspaceSecretFiles(authDirectory, authAlias))
        val chat = WorkspaceProtectedChatRecords(WorkspaceSecretFiles(chatDirectory, chatAlias))
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        try {
            test(chatDirectory, auth, chat, keyStore, chatAlias)
        } finally {
            keyStore.deleteEntry(authAlias)
            keyStore.deleteEntry(chatAlias)
            root.deleteRecursively()
        }
    }

    private fun fileName(key: String) =
        MessageDigest.getInstance("SHA-256").digest(key.encodeToByteArray()).joinToString("") { "%02x".format(it.toInt() and 0xff) }
}
