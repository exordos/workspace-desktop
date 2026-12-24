package com.exordos.workspace.android.auth

import java.io.IOException
import java.security.GeneralSecurityException
import java.security.ProviderException
import uniffi.workspace_android.AndroidSecretStore
import uniffi.workspace_android.SecretStoreException

/** Передаёт Core только результат операции и безопасную категорию ошибки. */
internal class WorkspaceProtectedStore(private val files: WorkspaceSecretFiles) : AndroidSecretStore {
    override fun load(key: String): String? = withStorage { files.load(key) }

    override fun save(key: String, value: String) = withStorage { files.save(key, value) }

    override fun remove(key: String) = withStorage { files.remove(key) }

    private inline fun <T> withStorage(operation: () -> T): T =
        try {
            operation()
        } catch (_: IOException) {
            throw unavailable()
        } catch (_: GeneralSecurityException) {
            throw unavailable()
        } catch (_: ProviderException) {
            throw unavailable()
        } catch (_: SecurityException) {
            throw unavailable()
        }

    private fun unavailable(): SecretStoreException =
        SecretStoreException.Unavailable()
}
