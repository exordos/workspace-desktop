package com.exordos.workspace.android.auth

import android.app.Application
import android.content.Intent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.exordos.workspace.android.R
import com.exordos.workspace.android.WorkspaceTls
import com.exordos.workspace.android.notifications.WorkspaceNotificationTaps
import com.exordos.workspace.android.notifications.isWorkspaceNotificationTap
import com.exordos.workspace.android.shell.WorkspaceEditingSession
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.workspace_android.AndroidPushDelivery
import uniffi.workspace_android.AndroidPushException
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SessionException
import uniffi.workspace_android.SessionSnapshot
import uniffi.workspace_android.SessionStatus
import uniffi.workspace_android.SessionSubscription
import uniffi.workspace_android.WorkspaceProfile
import uniffi.workspace_android.openProtectedProfile

/** Держит один профиль и подписку на снимки Core при пересоздании окна. */
internal class WorkspaceProfileViewModel(application: Application) : AndroidViewModel(application) {
    var profile by mutableStateOf<WorkspaceProfile?>(null)
        private set
    var sessions by mutableStateOf<List<SessionSnapshot>>(emptyList())
        private set
    var restoring by mutableStateOf(true)
        private set
    var error by mutableStateOf<Int?>(null)
        private set
    private var preferredAccount by mutableStateOf<String?>(null)
    private var profileJob: Job? = null
    private var pushProfile: WorkspaceProfile? = null
    private var pushJob: Job? = null
    private var pushOwners = emptySet<Pair<OwnerContext, ULong>>()
    var pendingLink by mutableStateOf<WorkspaceLinkRequest?>(null)
        private set
    private var linkSequence = 0L
    private var acceptedLink = 0L
    private val notificationTaps = WorkspaceNotificationTaps(application)

    /** Принимает ссылку или одноразовый переход, детали адреса проверяет Core. */
    fun acceptIntent(intent: Intent?) {
        val uri = intent?.data ?: return
        if (intent.isWorkspaceNotificationTap()) {
            val sequence = ++linkSequence
            viewModelScope.launch {
                val target = withContext(Dispatchers.IO) { notificationTaps.take(intent) } ?: return@launch
                ensureActive()
                publishLink(WorkspaceLinkRequest(sequence, target.address, target))
            }
            return
        }
        if (intent.action != Intent.ACTION_VIEW || uri.scheme != "ew" || uri.host != "open") return
        val address = uri.toString()
        if (address.length > 8192) return
        publishLink(WorkspaceLinkRequest(++linkSequence, address))
    }

    private fun publishLink(request: WorkspaceLinkRequest) {
        if (request.id <= acceptedLink) return
        acceptedLink = request.id
        pendingLink = request
    }

    fun finishIntent(id: Long) {
        if (pendingLink?.id == id) pendingLink = null
    }
    var editingSession by mutableStateOf<WorkspaceEditingSession?>(null)
        private set

    val selectedSession: SessionSnapshot?
        get() = sessions.firstOrNull { it.owner.accountId == preferredAccount }
            ?: sessions.firstOrNull { it.status == SessionStatus.ACTIVE }

    init {
        restart()
    }

    /** Открывает тот же приватный профиль после устранимой ошибки запуска. */
    fun restart() {
        if (profileJob?.isCompleted == false) return
        profileJob = viewModelScope.launch {
            restoring = true
            error = null
            var opened: WorkspaceProfile? = null
            var subscription: SessionSubscription? = null
            try {
                val application = getApplication<Application>()
                val tlsReady = withContext(Dispatchers.IO) { WorkspaceTls.isAvailable(application) }
                if (!tlsReady) {
                    throw SessionException.WorkerUnavailable()
                }
                val root = application.noBackupFilesDir
                val files = WorkspaceSecretFiles(File(root, "workspace-secrets"), "workspace-auth-secrets")
                val chatKeys = WorkspaceSecretFiles(File(root, "workspace-chat-key-records"), "workspace-chat-key-records")
                acquireAuthHandle(
                    acquire = {
                        openProtectedProfile(
                            File(root, "workspace-profile").absolutePath,
                            WorkspaceProtectedStore(files),
                            WorkspaceProtectedChatRecords(chatKeys),
                        )
                    },
                    release = ::releaseWorkspaceProfile,
                    accept = { opened = it },
                )
                val current = checkNotNull(opened)
                val pushFiles = WorkspaceSecretFiles(File(root, "workspace-push-secrets"), "workspace-push-secrets")
                try {
                    current.attachPushLifecycle(WorkspaceProtectedStore(pushFiles))
                    ensureActive()
                    pushProfile = current
                } catch (_: AndroidPushException) {
                    // Основная сессия остаётся доступной при сбое локального журнала уведомлений.
                }
                val stream = current.subscribeToSessions()
                subscription = stream
                val preferred = readPreferredAccount(current::preferredAccount)
                ensureActive()
                preferredAccount = preferred
                profile = current
                coroutineScope {
                    launch {
                        try {
                            current.restore()
                        } catch (failure: SessionException) {
                            error = failure.messageResource()
                        } finally {
                            restoring = false
                            refreshEditingSession()
                            schedulePushCleanup(current)
                        }
                    }
                    while (true) {
                        val previousOwners = confirmedPushOwners()
                        sessions = stream.next() ?: break
                        refreshEditingSession()
                        if (confirmedPushOwners() != previousOwners) schedulePushCleanup(current)
                    }
                }
            } catch (failure: SessionException) {
                error = failure.messageResource()
            } finally {
                restoring = false
                profile = null
                pushProfile = null
                pushJob?.cancel()
                pushOwners = emptySet()
                refreshEditingSession()
                try {
                    try {
                        subscription?.stop()
                    } finally {
                        subscription?.close()
                    }
                } finally {
                    withContext(NonCancellable) {
                        opened?.let { releaseWorkspaceProfile(it) }
                    }
                }
            }
        }
    }

    /** На главном потоке сверяет обёртку с открытым профилем перед вызовом UniFFI. */
    @androidx.annotation.MainThread
    fun cancelLogin(attemptProfile: WorkspaceProfile, attemptId: ULong) {
        cancelLoginIfOpen(profile, attemptProfile, attemptId, attemptProfile::cancelLogin)
    }

    /** Передаёт Core возврат Android-приложения на передний план. */
    fun onForeground() {
        try {
            val current = profile ?: return
            val active = selectedSession?.takeIf { it.status == SessionStatus.ACTIVE }
            if (active == null) current.wakeRealtime()
            else current.resumeWorkspace(active.owner, active.generation)
            schedulePushCleanup(current)
        } catch (_: SessionException) {
            // Следующее обновление снимка покажет состояние профиля.
        }
    }

    private fun confirmedPushOwners() = sessions.asSequence()
        .filter { it.status == SessionStatus.ACTIVE }
        .map { it.owner to it.generation }
        .toSet()

    /** Передаёт Core только сверку прежних регистраций этого приложения. */
    private fun schedulePushCleanup(current: WorkspaceProfile) {
        if (restoring || pushProfile !== current || profile !== current) return
        val owners = confirmedPushOwners()
        if (pushJob?.isActive == true && owners == pushOwners) return
        pushJob?.cancel()
        pushOwners = owners
        val applicationId = getApplication<Application>().packageName
        pushJob = viewModelScope.launch {
            for ((owner, generation) in owners) {
                if (profile !== current || (owner to generation) !in confirmedPushOwners()) continue
                try {
                    current.reconcileAndroidPush(owner, generation, applicationId, AndroidPushDelivery.ProviderUnavailable)
                } catch (_: AndroidPushException) {
                    // Core оставляет допустимый повтор для следующего подтверждённого входа.
                }
            }
        }
    }

    /** Переключает текущий показ для ссылки, не записывая предпочтение без действия пользователя. */
    fun selectForIncomingLink(target: SessionSnapshot): Boolean {
        if (editingSession?.blocksIncomingLink == true) return false
        val active = sessions.any {
            it.owner == target.owner && it.generation == target.generation && it.status == SessionStatus.ACTIVE
        }
        if (active) {
            preferredAccount = target.owner.accountId
            refreshEditingSession()
        }
        return active
    }

    /** Записывает выбор уже подтверждённого владельца и поколения. */
    suspend fun select(profile: WorkspaceProfile, target: SessionSnapshot) {
        profile.savePreferredAccount(target.owner, target.generation)
        kotlinx.coroutines.currentCoroutineContext().ensureActive()
        preferredAccount = target.owner.accountId
        refreshEditingSession()
        error = null
    }

    /** Повторяет восстановление по тому поколению, которое выбрал пользователь. */
    suspend fun retry(profile: WorkspaceProfile, target: SessionSnapshot) {
        profile.retrySession(target.owner, target.generation)
        error = null
    }

    /** Завершает выбранный вход и сохраняет запасной, если Core ещё не выбрал другой. */
    suspend fun logout(profile: WorkspaceProfile, target: SessionSnapshot) {
        withContext(Dispatchers.IO) { notificationTaps.revoke(target.owner) }
        profile.logout(target.owner, target.generation)
        val current = readPreferredAccount(profile::preferredAccount)
        val fallback = sessions.firstOrNull {
            it.status == SessionStatus.ACTIVE && it.owner.accountId != target.owner.accountId
        }
        preferredAccount = when {
            current != null -> current
            fallback != null -> profile.saveFallbackAccount(fallback.owner, fallback.generation)
            else -> null
        }
        refreshEditingSession()
    }

    /** Оставляет один ключ показа при конфигурационной смене Activity и отзывает его при смене входа. */
    private fun refreshEditingSession() {
        val activeProfile = profile
        val active = selectedSession?.takeIf { !restoring && it.status == SessionStatus.ACTIVE }
        val current = editingSession
        if (current?.profile === activeProfile && current?.owner == active?.owner &&
            current?.generation == active?.generation
        ) return
        current?.close()
        editingSession = if (activeProfile != null && active != null) {
            WorkspaceEditingSession(activeProfile, active.owner, active.generation)
        } else null
    }

    override fun onCleared() {
        editingSession?.close()
        editingSession = null
        super.onCleared()
    }
}

internal fun SessionException.messageResource(): Int = when (this) {
    is SessionException.Storage -> R.string.auth_storage_unavailable
    else -> R.string.auth_unavailable
}

/** Останавливает работу профиля и освобождает UniFFI handle даже при ошибке остановки. */
internal suspend fun releaseWorkspaceProfile(profile: WorkspaceProfile) {
    try {
        profile.shutdown()
    } catch (_: SessionException) {
        // Закрытие handle остаётся обязательным при ошибке остановки.
    } finally {
        profile.close()
    }
}
