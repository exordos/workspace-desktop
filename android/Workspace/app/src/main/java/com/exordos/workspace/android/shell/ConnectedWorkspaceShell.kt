package com.exordos.workspace.android.shell

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.auth.WorkspaceTopicDestination
import com.exordos.workspace.android.calendar.ConnectedWorkspaceCalendar
import com.exordos.workspace.android.chat.ConnectedWorkspaceChat
import com.exordos.workspace.android.mail.ConnectedWorkspaceMail
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.SectionReadException
import uniffi.workspace_android.SectionWriteException
import uniffi.workspace_android.WorkspaceProfile

/** Открывает только разделы активного входа. Смена показа отзывает прежний UI и его чтения. */
@Composable
internal fun ConnectedWorkspaceShell(
    profile: WorkspaceProfile,
    owner: OwnerContext,
    generation: ULong,
    presentationKey: Long,
    availableSections: Set<WorkspaceSection>,
    profileContent: @Composable () -> Unit,
    servicesContent: (@Composable () -> Unit)? = null,
    retainedEditors: WorkspaceEditingSession? = null,
    topicDestination: WorkspaceTopicDestination? = null,
    onTopicHandled: (Boolean) -> Unit = {},
) {
    val presentation = WorkspacePresentation(owner.accountId, generation, presentationKey)
    key(profile, owner, presentation) {
        val ownStore = retainedEditors?.takeIf {
            it.profile === profile && it.owner == owner && it.generation == generation
        }
        val editors = ownStore ?: remember { WorkspaceEditingSession(profile, owner, generation) }
        if (ownStore == null) {
            DisposableEffect(editors) { onDispose { editors.close() } }
        }
        var selection by rememberSaveable {
            mutableStateOf(WorkspaceSection.Chat.name)
        }
        val context = LocalContext.current
        val appearanceStore = remember(context) { WorkspaceAppearanceStore(context) }
        var appearance by remember(owner.accountId, appearanceStore) {
            mutableStateOf(appearanceStore.read(owner.accountId))
        }
        var appearanceOpen by rememberSaveable { mutableStateOf(false) }
        LaunchedEffect(topicDestination, editors.editorVisible) {
            if (!editors.editorVisible && topicDestination != null && WorkspaceSection.Chat in availableSections) {
                appearanceOpen = false
                selection = WorkspaceSection.Chat.name
            }
        }
        var chatHistoryVisible by remember { mutableStateOf(false) }
        val editorSection = when {
            editors.mailRoute != null -> WorkspaceSection.Mail
            editors.calendarRoute != null -> WorkspaceSection.Calendar
            else -> null
        }
        val selected = editorSection?.takeIf { it in availableSections } ?: WorkspaceSection.entries.firstOrNull {
            it.name == selection && it in availableSections
        } ?: WorkspaceSection.entries.firstOrNull { it in availableSections }
        if (selected != null) CompositionLocalProvider(
            LocalWorkspaceAppearance provides appearance,
            LocalOpenWorkspaceAppearance provides { appearanceOpen = true },
        ) {
            WorkspaceShell(
                state = WorkspaceShellState(
                    presentation, selected, availableSections,
                    showBottomBar = !editors.editorVisible && (selected != WorkspaceSection.Chat || !chatHistoryVisible),
                ),
                onSectionSelected = {
                    if (!editors.editorVisible && it != selected) {
                        appearanceOpen = false
                        selection = it.name
                    }
                },
            ) { section ->
                when (section) {
                    WorkspaceSection.Chat -> ConnectedWorkspaceChat(
                        profile, owner, generation, editors, topicDestination, onTopicHandled,
                    ) { chatHistoryVisible = it }
                    WorkspaceSection.Mail -> ConnectedWorkspaceMail(profile, owner, generation, editors)
                    WorkspaceSection.Calendar -> ConnectedWorkspaceCalendar(profile, owner, generation, editors)
                    WorkspaceSection.Profile -> if (appearanceOpen) {
                        WorkspaceAppearanceScreen(
                            appearance = appearance,
                            onChange = {
                                appearanceStore.write(owner.accountId, it)
                                appearance = it
                            },
                            onBack = { appearanceOpen = false },
                        )
                    } else profileContent()
                    WorkspaceSection.Services -> {
                        if (servicesContent != null) servicesContent()
                        else WorkspaceSectionProblem(section.title, SectionProblem.Unavailable)
                    }
                }
            }
        }
    }
}

internal enum class SectionProblem {
    Stale, Denied, Unavailable, InvalidInput, NotFound,
}

internal sealed interface SectionRead<out T> {
    data class Data<T>(val value: T) : SectionRead<T>
    data class Failed(val problem: SectionProblem) : SectionRead<Nothing>
    data object Loading : SectionRead<Nothing>
}

/** Сохраняет категорию Core и отзывает ответ, если владелец UI уже закрыл экран. */
internal suspend fun <T> readWorkspaceSection(request: suspend () -> T): SectionRead<T> =
    try {
        val result = request()
        currentCoroutineContext().ensureActive()
        SectionRead.Data(result)
    } catch (error: SectionReadException) {
        currentCoroutineContext().ensureActive()
        SectionRead.Failed(error.toProblem())
    }

internal fun SectionReadException.toProblem(): SectionProblem = when (this) {
    is SectionReadException.StaleSession -> SectionProblem.Stale
    is SectionReadException.Denied -> SectionProblem.Denied
    is SectionReadException.Unavailable -> SectionProblem.Unavailable
    is SectionReadException.InvalidInput -> SectionProblem.InvalidInput
    is SectionReadException.NotFound -> SectionProblem.NotFound
}

@StringRes
internal fun SectionWriteException.messageResource(): Int = when (this) {
    is SectionWriteException.StaleSession -> R.string.workspace_section_stale
    is SectionWriteException.Denied -> R.string.workspace_section_denied
    is SectionWriteException.Unavailable -> R.string.workspace_section_unavailable
    is SectionWriteException.InvalidInput -> R.string.workspace_write_invalid
    is SectionWriteException.NotFound -> R.string.workspace_section_not_found
    is SectionWriteException.Conflict -> R.string.workspace_write_conflict
    is SectionWriteException.UnknownOutcome -> R.string.workspace_write_unknown
}

@Composable
internal fun WorkspaceSectionProblem(
    @StringRes title: Int,
    problem: SectionProblem,
    onRetry: (() -> Unit)? = null,
    onBack: (() -> Unit)? = null,
) {
    BackHandler(enabled = onBack != null) { onBack?.invoke() }
    Column(Modifier.fillMaxSize()) {
        WorkspaceSectionHeader(
            stringResource(title),
            leading = onBack?.let { back ->
                {
                    val label = stringResource(R.string.workspace_section_back)
                    TextButton(onClick = back, modifier = Modifier.semantics { contentDescription = label }) {
                        Text("‹", Modifier.clearAndSetSemantics {})
                    }
                }
            },
        )
        Box(Modifier.weight(1f).fillMaxSize().padding(20.dp), contentAlignment = Alignment.Center) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                val message = when (problem) {
                    SectionProblem.Stale -> R.string.workspace_section_stale
                    SectionProblem.Denied -> R.string.workspace_section_denied
                    SectionProblem.Unavailable -> R.string.workspace_section_unavailable
                    SectionProblem.InvalidInput -> R.string.workspace_section_invalid
                    SectionProblem.NotFound -> R.string.workspace_section_not_found
                }
                Text(stringResource(message), color = WorkspaceSecondary, style = WorkspaceBody)
                if (problem == SectionProblem.Unavailable && onRetry != null) {
                    TextButton(onClick = onRetry) { Text(stringResource(R.string.workspace_section_retry)) }
                }
            }
        }
    }
}

@Composable
internal fun WorkspaceSectionLoading(onBack: (() -> Unit)? = null) {
    BackHandler(enabled = onBack != null) { onBack?.invoke() }
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        CircularProgressIndicator(Modifier.testTag("workspaceSectionLoading"))
    }
}
