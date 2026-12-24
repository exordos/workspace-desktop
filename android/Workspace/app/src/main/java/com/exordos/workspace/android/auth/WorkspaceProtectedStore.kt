package com.exordos.workspace.android.auth

import java.io.IOException
import java.security.GeneralSecurityException
import java.security.ProviderException
import uniffi.workspace_android.AndroidChatKeyRecords
import uniffi.workspace_android.AndroidSecretStore
import uniffi.workspace_android.SecretStoreException

/** Передаёт Core только результат операции и безопасную категорию ошибки. */
internal class WorkspaceProtectedStore(private val files: WorkspaceSecretFiles) : AndroidSecretStore {
    override fun load(key: String): String? = withStorage { files.load(key) }

    override fun save(key: String, value: String) = withStorage { files.save(key, value) }

    override fun remove(key: String) = withStorage { files.remove(key) }
}

/** Передаёт Core двоичные записи ключей из отдельной области защищённого хранилища. */
internal class WorkspaceProtectedChatRecords(private val files: WorkspaceSecretFiles) : AndroidChatKeyRecords {
    override fun read(key: String): ByteArray? = withStorage { files.loadBytes(key) }

    override fun write(key: String, value: ByteArray) {
        try {
            withStorage { files.saveBytes(key, value) }
        } finally {
            // UniFFI передаёт записи отдельным массивом на время этой операции.
            value.fill(0)
        }
    }
}

private inline fun <T> withStorage(operation: () -> T): T =
    try {
        operation()
    } catch (_: IOException) {
        throw SecretStoreException.Unavailable()
    } catch (_: GeneralSecurityException) {
        throw SecretStoreException.Unavailable()
    } catch (_: ProviderException) {
        throw SecretStoreException.Unavailable()
    } catch (_: SecurityException) {
        throw SecretStoreException.Unavailable()
    }
