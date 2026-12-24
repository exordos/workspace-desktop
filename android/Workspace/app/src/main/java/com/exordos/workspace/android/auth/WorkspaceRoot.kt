package com.exordos.workspace.android.auth

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.OrganizationCheck
import com.exordos.workspace.android.R
import com.exordos.workspace.android.notifications.WorkspaceNotificationSettings
import com.exordos.workspace.android.shell.WorkspaceAppearanceEntry
import com.exordos.workspace.android.WorkspaceApp
import com.exordos.workspace.android.shell.ConnectedWorkspaceShell
import com.exordos.workspace.android.shell.WorkspaceSection
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.workspace_android.LoginAttempt
import uniffi.workspace_android.LoginException
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.SessionException
import uniffi.workspace_android.SessionSnapshot
import uniffi.workspace_android.SessionStatus

private sealed interface SignInRoute {
    data class Organization(val address: String = "") : SignInRoute
    data class Credentials(
        val organization: OrganizationCheck.Confirmed,
        val login: String = "",
        val recovery: SessionSnapshot? = null,
    ) : SignInRoute
    class Otp(val credentials: Credentials, val password: String) : SignInRoute
    data class Projects(val credentials: Credentials, val attempt: LoginAttempt) : SignInRoute
}

/** Ведёт вход, выбор аккаунта и рабочий маршрут по снимкам одного профиля Core. */
@Composable
internal fun WorkspaceRoot(
    model: WorkspaceProfileViewModel,
    checkOrganization: suspend (String) -> OrganizationCheck,
) {
    val profile = model.profile
    if (model.restoring || profile == null) {
        WorkspaceProfileStatus(model)
        return
    }

    var route by remember(profile) { mutableStateOf<SignInRoute?>(null) }
    var running by remember(profile) { mutableStateOf<Job?>(null) }
    var working by remember(profile) { mutableStateOf(false) }
    var error by remember(profile) { mutableStateOf<Int?>(null) }
    val scope = rememberCoroutineScope()
    val selected = model.selectedSession
    val currentRoute = route
    var acceptedAttempt by remember(profile) { mutableStateOf<ULong?>(null) }

    fun cancelAcceptedAttempt() {
        val id = acceptedAttempt ?: return
        acceptedAttempt = null
        model.cancelLogin(profile, id)
    }

    DisposableEffect(profile) {
        onDispose { cancelAcceptedAttempt() }
    }

    fun moveTo(next: SignInRoute?) {
        val previous = running
        running = null
        working = false
        error = null
        route = next
        previous?.cancel()
        cancelAcceptedAttempt()
    }

    fun back() {
        moveTo(
            when (val from = route) {
                is SignInRoute.Credentials -> if (from.recovery != null) null else SignInRoute.Organization(from.organization.origin)
                is SignInRoute.Otp -> from.credentials
                is SignInRoute.Projects -> from.credentials
                else -> null
            }
        )
    }

    fun perform(action: suspend CoroutineScope.() -> Unit) {
        if (working) return
        working = true
        error = null
        running = scope.launch {
            try {
                action()
            } catch (failure: SessionException) {
                ensureActive()
                error = failure.messageResource()
            } catch (failure: LoginException) {
                ensureActive()
                error = failure.messageResource()
            } finally {
                if (isActive) working = false
            }
        }
    }

    fun begin(credentials: SignInRoute.Credentials, password: String, otp: String?) {
        perform {
            val recovery = credentials.recovery
            try {
                acquireAuthHandle(
                    acquire = {
                        if (recovery == null) {
                            profile.beginLogin(credentials.organization.origin, credentials.login, password, otp)
                        } else {
                            profile.beginSessionRecovery(recovery.owner, recovery.generation, credentials.login, password, otp)
                        }
                    },
                    release = { model.cancelLogin(profile, it.id) },
                    accept = {
                        route = SignInRoute.Projects(credentials, it)
                        acceptedAttempt = it.id
                    },
                )
            } catch (_: LoginException.OtpRequired) {
                ensureActive()
                if (otp == null) {
                    route = SignInRoute.Otp(credentials, password)
                } else {
                    error = R.string.auth_invalid_otp
                }
            }
        }
    }

    fun selectProject(projects: SignInRoute.Projects, projectId: String) {
        perform {
            val confirmed = profile.completeLogin(projects.attempt.id, projectId)
            if (acceptedAttempt == projects.attempt.id) acceptedAttempt = null
            ensureActive()
            val snapshot = withTimeoutOrNull(10_000) {
                snapshotFlow {
                    model.sessions.firstOrNull {
                        it.owner == confirmed.owner && it.generation == confirmed.generation
                    }
                }.filterNotNull().first()
            }
            if (snapshot?.status == SessionStatus.ACTIVE) {
                model.select(profile, snapshot)
                route = null
            } else {
                route = null
                error = R.string.auth_unavailable
            }
        }
    }

    fun selectAccount(accountId: String, generation: ULong) {
        val target = model.sessions.firstOrNull { it.owner.accountId == accountId && it.generation == generation } ?: return
        when (target.status) {
            SessionStatus.ACTIVE -> perform { model.select(profile, target) }
            SessionStatus.TEMPORARILY_UNAVAILABLE -> perform { model.retry(profile, target) }
            SessionStatus.REAUTHENTICATION_REQUIRED -> moveTo(
                SignInRoute.Credentials(
                    organization = OrganizationCheck.Confirmed(target.owner.server, target.owner.server),
                    login = target.login.orEmpty(),
                    recovery = target,
                )
            )
            SessionStatus.SIGNING_OUT -> perform { model.logout(profile, target) }
            SessionStatus.RESTORING -> Unit
        }
    }

    val pendingLink = model.pendingLink
    val routableLink = pendingLink.readyToRoute(model.editingSession)
    val candidates = model.sessions
    var linkTarget by remember(profile, pendingLink) { mutableStateOf<Pair<SessionSnapshot, WorkspaceTopicDestination>?>(null) }
    LaunchedEffect(profile, routableLink, currentRoute, candidates, working) {
        if (routableLink != null && currentRoute == null && !working && linkTarget == null) {
            var unresolved = false
            val matches = candidates.filter(routableLink::canResolveWith).mapNotNull { account ->
                try {
                    val tap = routableLink.notification
                    val destination = if (tap == null) {
                        profile.resolveWorkspaceTopicLink(account.owner, account.generation, routableLink.address)
                    } else {
                        profile.resolveAndroidNotificationTopic(
                            account.owner, account.generation, tap.loginInstanceId, routableLink.address,
                        )
                    }
                    destination?.let { account to WorkspaceTopicDestination(it.streamId, it.topicId) }
                } catch (_: SectionReadException) {
                    unresolved = true
                    null
                }
            }
            ensureActive()
            if (model.pendingLink.readyToRoute(model.editingSession)?.id == routableLink.id && route == null && !working) {
                val match = matches.singleOrNull().takeUnless { unresolved }
                if (match != null && model.selectForIncomingLink(match.first)) {
                    linkTarget = match
                } else if (candidates.isNotEmpty() && candidates.none { it.status == SessionStatus.RESTORING }) {
                    error = R.string.auth_link_unavailable
                    model.finishIntent(routableLink.id)
                }
            }
        }
    }

    val resolved = linkTarget
    LaunchedEffect(resolved, candidates) {
        if (resolved != null && pendingLink != null && candidates.none {
                it.owner == resolved.first.owner && it.generation == resolved.first.generation &&
                    it.status == SessionStatus.ACTIVE
            }) {
            error = R.string.auth_link_unavailable
            model.finishIntent(pendingLink.id)
        }
    }

    BackHandler(enabled = currentRoute != null, onBack = ::back)
    val profileStatus = error ?: model.error
    val accountContent: @Composable () -> Unit = {
        var profileRefresh by remember(profile, selected?.owner, selected?.generation) { mutableStateOf(0) }
        val session = model.editingSession?.takeIf {
            selected != null && it.profile === profile && it.owner == selected.owner && it.generation == selected.generation
        }
        val identity = workspaceProfileDisplay(profile, selected, profileRefresh, session?.ownAvatar?.confirmed)
        WorkspaceAccountSettings(
            accounts = model.sessions.map { it.accountRow(selected) },
            busy = working,
            error = profileStatus,
            identity = identity?.first,
            editingContent = if (selected?.status == SessionStatus.ACTIVE) {
                {
                    key(profile, selected.owner, selected.generation, session?.presentationKey) {
                        if (session != null) {
                            WorkspaceOwnAvatarEditor(session, identity?.first?.hasAvatar == true)
                        }
                        WorkspaceProfileEditor(profile, selected, identity?.second) { profileRefresh++ }
                    }
                }
            } else null,
            maintenanceContent = if (session?.active == true) {
                {
                    key(session.presentationKey) {
                        WorkspaceMediaCacheSettings(
                            estimate = {
                                if (!session.active) throw SectionReadException.StaleSession()
                                session.profile.estimateProfileMediaCache(session.owner, session.generation)
                            },
                            clear = {
                                if (!session.active) throw SectionWriteException.StaleSession()
                                session.profile.clearProfileMediaCache(session.owner, session.generation)
                            },
                        )
                        WorkspaceNotificationSettings()
                        WorkspaceAppearanceEntry()
                    }
                }
            } else null,
            onAccountClicked = ::selectAccount,
            onAdd = { moveTo(SignInRoute.Organization()) },
            onLogout = { accountId, generation ->
                val target = model.sessions.firstOrNull { it.owner.accountId == accountId && it.generation == generation }
                if (target != null) perform { model.logout(profile, target) }
            },
        )
    }

    when {
        currentRoute is SignInRoute.Credentials -> WorkspaceCredentialsScreen(
            organizationName = currentRoute.organization.name,
            origin = currentRoute.organization.origin,
            initialLogin = currentRoute.login,
            busy = working,
            error = error,
            onSubmit = { login, password -> begin(currentRoute.copy(login = login), password, null) },
            onBack = ::back,
        )
        currentRoute is SignInRoute.Otp -> WorkspaceOtpScreen(
            busy = working,
            error = error,
            onSubmit = { otp -> begin(currentRoute.credentials, currentRoute.password, otp) },
            onBack = ::back,
        )
        currentRoute is SignInRoute.Projects -> WorkspaceProjectsScreen(
            projects = currentRoute.attempt.projects.map { AuthProject(it.id, it.name) },
            busy = working,
            error = error,
            onSelect = { selectProject(currentRoute, it) },
            onBack = ::back,
        )
        currentRoute is SignInRoute.Organization || model.sessions.isEmpty() -> WorkspaceApp(
            checkOrganization = checkOrganization,
            initialAddress = (currentRoute as? SignInRoute.Organization)?.address.orEmpty(),
            onOrganizationConfirmed = { moveTo(SignInRoute.Credentials(it)) },
        )
        selected?.status == SessionStatus.ACTIVE -> {
            ConnectedWorkspaceShell(
                profile = profile,
                owner = selected.owner,
                generation = selected.generation,
                presentationKey = model.editingSession?.presentationKey ?: 0L,
                availableSections = setOf(WorkspaceSection.Chat, WorkspaceSection.Calendar, WorkspaceSection.Mail, WorkspaceSection.Profile),
                profileContent = accountContent,
                retainedEditors = model.editingSession,
                topicDestination = resolved?.takeIf {
                    it.first.owner == selected.owner && it.first.generation == selected.generation
                }?.second,
                onTopicHandled = { opened ->
                    if (!opened) error = R.string.auth_link_unavailable
                    pendingLink?.let { model.finishIntent(it.id) }
                },
            )
        }
        else -> MaterialTheme(colorScheme = AuthColors) {
            Column(
                modifier = Modifier.fillMaxSize().background(AuthColors.background).safeDrawingPadding(),
            ) {
                accountContent()
            }
        }
    }
}

@Composable
private fun WorkspaceProfileStatus(model: WorkspaceProfileViewModel) {
    Column(
        modifier = Modifier.fillMaxSize().background(Color(0xFF1B1B1D)).safeDrawingPadding().padding(20.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Text(
            text = stringResource(model.error ?: R.string.auth_account_restoring),
            color = Color.White,
            style = MaterialTheme.typography.bodyLarge,
        )
        if (model.error != null && !model.restoring) {
            TextButton(onClick = model::restart) { Text(stringResource(R.string.auth_account_retry)) }
        }
    }
}

private fun SessionSnapshot.accountRow(selected: SessionSnapshot?): WorkspaceAccountRow {
    val current = selected != null && selected.owner == owner && selected.generation == generation
    val statusText = when (status) {
        SessionStatus.ACTIVE -> if (current) R.string.auth_account_current else R.string.auth_account_active
        SessionStatus.RESTORING -> R.string.auth_account_restoring
        SessionStatus.SIGNING_OUT -> R.string.auth_account_signing_out
        SessionStatus.TEMPORARILY_UNAVAILABLE -> R.string.auth_unavailable
        SessionStatus.REAUTHENTICATION_REQUIRED -> R.string.auth_account_reauthenticate
    }
    val action = when (status) {
        SessionStatus.ACTIVE -> if (current) null else R.string.auth_account_select
        SessionStatus.RESTORING -> null
        SessionStatus.TEMPORARILY_UNAVAILABLE, SessionStatus.SIGNING_OUT -> R.string.auth_account_retry
        SessionStatus.REAUTHENTICATION_REQUIRED -> R.string.auth_account_reauthenticate
    }
    return WorkspaceAccountRow(
        id = owner.accountId,
        generation = generation,
        title = login ?: owner.server,
        origin = stringProjectOrigin(owner.server, owner.projectId),
        selected = current,
        status = statusText,
        action = action,
    )
}

private fun stringProjectOrigin(server: String, projectId: String): String =
    "$server · ${projectId.takeLast(8)}"

private fun LoginException.messageResource(): Int = when (this) {
    is LoginException.InvalidCredentials -> R.string.auth_invalid_credentials
    is LoginException.InvalidOtp, is LoginException.OtpRequired -> R.string.auth_invalid_otp
    is LoginException.InvalidServer -> R.string.organization_invalid_address
    is LoginException.AttemptUnavailable -> R.string.auth_attempt_expired
    is LoginException.UnknownProject -> R.string.auth_project_unavailable
    is LoginException.NoProjects -> R.string.auth_no_projects
    is LoginException.Storage -> R.string.auth_storage_unavailable
    else -> R.string.auth_unavailable
}
