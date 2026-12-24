package com.exordos.workspace.android.auth

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import java.io.File
import java.io.IOException
import java.security.KeyStore
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

private const val KeyStoreName = "AndroidKeyStore"
private const val RecordVersion: Byte = 1
private const val IvLength = 12
private const val TagBits = 128
private const val Transformation = "AES/GCM/NoPadding"
private val fileLock = Any()

/** Хранит приватные записи профиля в файлах, защищённых ключом Android Keystore. */
internal class WorkspaceSecretFiles(
    private val directory: File,
    private val keyAlias: String,
) {
    fun load(key: String): String? {
        val plain = loadBytes(key) ?: return null
        try {
            return plain.decodeToString(throwOnInvalidSequence = true)
        } finally {
            plain.fill(0)
        }
    }

    /** Возвращает исходные байты, оставляя null только для отсутствующей записи. */
    fun loadBytes(key: String): ByteArray? = synchronized(fileLock) {
        val file = recordFile(key)
        if (!exists(file)) {
            if (File(directory, "${file.baseFile.name}.new").exists()) {
                throw IOException("Secret file has an unfinished first write")
            }
            return@synchronized null
        }
        val record = file.readFully()
        if (record.size < 1 + IvLength + TagBits / 8 || record[0] != RecordVersion) {
            throw IOException("Invalid secret file")
        }

        val cipher = Cipher.getInstance(Transformation)
        cipher.init(
            Cipher.DECRYPT_MODE,
            getKey(create = false),
            GCMParameterSpec(TagBits, record, 1, IvLength),
        )
        cipher.updateAAD(key.encodeToByteArray())
        cipher.doFinal(record, 1 + IvLength, record.size - 1 - IvLength)
    }

    fun save(key: String, value: String) {
        val plain = value.encodeToByteArray()
        try {
            saveBytes(key, plain)
        } finally {
            plain.fill(0)
        }
    }

    /** Заменяет запись через тот же атомарный формат, сохраняя исходные байты. */
    fun saveBytes(key: String, value: ByteArray) = synchronized(fileLock) {
        val cipher = Cipher.getInstance(Transformation)
        cipher.init(Cipher.ENCRYPT_MODE, getKey(create = true))
        cipher.updateAAD(key.encodeToByteArray())
        val encrypted = cipher.doFinal(value)
        val iv = cipher.iv
        if (iv.size != IvLength) {
            throw IOException("Unexpected secret file initialization vector")
        }

        val file = recordFile(key)
        val record = byteArrayOf(RecordVersion) + iv + encrypted
        val output = file.startWrite()
        try {
            output.write(record)
            file.finishWrite(output)
        } catch (error: IOException) {
            file.failWrite(output)
            throw error
        }
        // AtomicFile сообщает часть ошибок переименования только в системном журнале.
        if (!file.readFully().contentEquals(record)) {
            throw IOException("Secret file update failed")
        }
    }

    fun remove(key: String) = synchronized(fileLock) {
        val file = recordFile(key)
        file.delete()
        if (exists(file) || File(directory, "${file.baseFile.name}.new").exists()) {
            throw IOException("Secret file removal failed")
        }
    }

    private fun getKey(create: Boolean): SecretKey {
        val keyStore = KeyStore.getInstance(KeyStoreName).apply { load(null) }
        val existing = keyStore.getKey(keyAlias, null)
        if (existing is SecretKey) {
            return existing
        }
        // Если ключ утрачен, не создаём новый поверх существующих записей.
        if (existing != null || !create || listRecords().isNotEmpty()) {
            throw IOException("Secret key unavailable")
        }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KeyStoreName).apply {
            init(
                KeyGenParameterSpec.Builder(
                    keyAlias,
                    KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
                ).setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .setRandomizedEncryptionRequired(true)
                    .build()
            )
        }.generateKey()
    }

    private fun recordFile(key: String): AtomicFile {
        val name = MessageDigest.getInstance("SHA-256").digest(key.encodeToByteArray())
            .joinToString("") { "%02x".format(it.toInt() and 0xff) }
        return AtomicFile(File(directory, name))
    }

    private fun exists(file: AtomicFile): Boolean {
        val records = listRecords()
        return file.baseFile.name in records || "${file.baseFile.name}.bak" in records
    }

    private fun listRecords(): Array<String> {
        if (!directory.exists()) {
            return emptyArray()
        }
        return directory.list() ?: throw IOException("Secret directory unavailable")
    }
}
