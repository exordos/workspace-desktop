package com.exordos.workspace.android.notifications

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.util.AtomicFile
import com.exordos.workspace.android.MainActivity
import java.io.File
import java.io.IOException
import java.util.UUID
import org.json.JSONException
import org.json.JSONObject
import uniffi.workspace_android.OwnerContext

private const val TapAction = "com.exordos.workspace.android.action.OPEN_NOTIFICATION"
private const val TapScheme = "workspace-notification"
private const val TapAuthority = "open"
private const val MaximumRecordBytes = 32 * 1024
internal const val WorkspaceNotificationTapDirectory = "workspace-notification-taps"
private val tapLock = Any()

internal data class WorkspaceNotificationTarget(
    val owner: OwnerContext,
    val loginInstanceId: String,
    val address: String,
)

internal fun Intent?.isWorkspaceNotificationTap(): Boolean = this?.action == TapAction

/** Хранит одноразовый переход в приватном каталоге между закрытым и открытым приложением. */
internal class WorkspaceNotificationTaps(
    private val context: Context,
    private val directory: File = File(context.noBackupFilesDir, WorkspaceNotificationTapDirectory),
) {
    /** Готовит явный переход для уже подтверждённой локальной карточки. */
    fun prepare(target: WorkspaceNotificationTarget): Intent {
        val address = Uri.parse(target.address)
        require(address.scheme == "ew" && address.host == "open" && target.address.length <= 8192)
        require(target.loginInstanceId.isNotBlank() && target.loginInstanceId.length <= 128)
        val token = UUID.randomUUID().toString()
        val contents = target.encode().toString().encodeToByteArray()
        require(contents.size <= MaximumRecordBytes)
        synchronized(tapLock) {
            val file = AtomicFile(File(directory, token))
            val output = file.startWrite()
            try {
                output.write(contents)
                file.finishWrite(output)
            } catch (issue: IOException) {
                file.failWrite(output)
                throw issue
            }
            if (!file.readFully().contentEquals(contents)) throw IOException("Notification route update failed")
        }
        return Intent(context, MainActivity::class.java).apply {
            action = TapAction
            data = Uri.Builder().scheme(TapScheme).authority(TapAuthority).appendPath(token).build()
            flags = Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP
        }
    }

    /** Позволяет системе открыть единственный подготовленный переход по явному нажатию. */
    fun pendingIntent(target: WorkspaceNotificationTarget): PendingIntent = PendingIntent.getActivity(
        context, 0, prepare(target), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_ONE_SHOT,
    )

    /** Принимает только UUID существующей локальной записи и погашает её до выдачи. */
    fun take(intent: Intent): WorkspaceNotificationTarget? {
        val data = intent.data ?: return null
        if (!intent.isWorkspaceNotificationTap() || data.scheme != TapScheme ||
            data.authority != TapAuthority || data.encodedQuery != null || data.encodedFragment != null) return null
        val token = data.pathSegments.singleOrNull()?.takeIf(::isCanonicalUuid) ?: return null
        return synchronized(tapLock) {
            val file = File(directory, token)
            val target = read(file) ?: return@synchronized null
            AtomicFile(file).delete()
            target.takeUnless { file.exists() }
        }
    }

    /** Убирает переходы исходного аккаунта, включая записи прежних поколений. */
    fun revoke(owner: OwnerContext) = synchronized(tapLock) {
        directory.listFiles().orEmpty().filter { isCanonicalUuid(it.name) }.forEach { file ->
            if (read(file)?.owner == owner) AtomicFile(file).delete()
        }
    }

    private fun read(file: File): WorkspaceNotificationTarget? {
        if (file.length() !in 1L..MaximumRecordBytes.toLong()) return null
        return try {
            val json = JSONObject(AtomicFile(file).readFully().decodeToString(throwOnInvalidSequence = true))
            WorkspaceNotificationTarget(
                owner = OwnerContext(
                    json.getString("account"), json.getString("server"), json.getString("organization"),
                    json.getString("project"), json.getString("user"),
                ),
                loginInstanceId = json.getString("login_instance").takeIf { it.isNotBlank() && it.length <= 128 }
                    ?: return null,
                address = json.getString("address"),
            )
        } catch (_: IOException) {
            null
        } catch (_: JSONException) {
            null
        }
    }
}

private fun WorkspaceNotificationTarget.encode(): JSONObject = JSONObject()
    .put("account", owner.accountId)
    .put("server", owner.server)
    .put("organization", owner.organizationId)
    .put("project", owner.projectId)
    .put("user", owner.userId)
    .put("login_instance", loginInstanceId)
    .put("address", address)

private fun isCanonicalUuid(value: String): Boolean =
    value.length == 36 && runCatching { UUID.fromString(value).toString() == value }.getOrDefault(false)
