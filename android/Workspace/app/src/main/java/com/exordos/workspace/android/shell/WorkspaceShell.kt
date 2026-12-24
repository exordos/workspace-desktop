package com.exordos.workspace.android.shell

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R

enum class WorkspaceSection(@param:StringRes val title: Int, @param:DrawableRes val icon: Int?) {
    Services(R.string.workspace_section_services, R.drawable.workspace_nav_services),
    Chat(R.string.workspace_section_chat, R.drawable.workspace_nav_chat),
    Calendar(R.string.workspace_section_calendar, R.drawable.workspace_nav_calendar),
    Mail(R.string.workspace_section_mail, R.drawable.workspace_nav_mail),
    Profile(R.string.workspace_section_profile, null),
}

/** Уникален для текущего показа подтверждённого входа, даже при возврате к тому же аккаунту. */
data class WorkspacePresentation(
    val ownerKey: String,
    val sessionGeneration: ULong,
    val presentationKey: Long,
)

data class WorkspaceProfileIcon(val avatar: ImageBitmap? = null, val initials: String = "")

data class WorkspaceShellState(
    val presentation: WorkspacePresentation,
    val selectedSection: WorkspaceSection,
    val availableSections: Set<WorkspaceSection>,
    val profile: WorkspaceProfileIcon = WorkspaceProfileIcon(),
    val showBottomBar: Boolean = true,
)

/** Переходы отдаёт владельцу сессии, сохраняет состояние вкладок внутри одного показа входа. */
@Composable
fun WorkspaceShell(
    state: WorkspaceShellState,
    onSectionSelected: (WorkspaceSection) -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable (WorkspaceSection) -> Unit,
) {
    val keyboardVisible = WindowInsets.ime.getBottom(LocalDensity.current) > 0
    MaterialTheme(colorScheme = WorkspaceFeatureColorScheme.copy(primary = WorkspaceAccent)) {
        Column(
            modifier
                .fillMaxSize()
                .testTag("workspaceShell")
                .background(WorkspaceBackground)
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal),
                )
                .imePadding(),
        ) {
            val contentInsets = if (state.showBottomBar) Modifier
            else Modifier.windowInsetsPadding(WindowInsets.navigationBars.only(WindowInsetsSides.Bottom))
            Box(Modifier.weight(1f).fillMaxWidth().then(contentInsets)) {
                key(state.presentation) {
                    val sectionStates = rememberSaveableStateHolder()
                    if (state.selectedSection in state.availableSections) {
                        sectionStates.SaveableStateProvider(state.selectedSection.name) {
                            content(state.selectedSection)
                        }
                    }
                }
            }
            if (!keyboardVisible && state.showBottomBar) {
                WorkspaceBottomBar(state, onSectionSelected)
            }
        }
    }
}

/** Размещает пиктограммы в порядке мобильного макета и учитывает системный низ окна. */
@Composable
private fun WorkspaceBottomBar(state: WorkspaceShellState, onSelect: (WorkspaceSection) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(topStart = 12.dp, topEnd = 12.dp))
            .background(WorkspaceSurface)
            .windowInsetsPadding(WindowInsets.navigationBars.only(WindowInsetsSides.Bottom))
            .padding(start = 12.dp, top = 8.dp, end = 12.dp, bottom = 8.dp)
            .selectableGroup(),
    ) {
        for (section in WorkspaceSection.entries) {
            if (section in state.availableSections) {
                WorkspaceBottomTab(
                    section = section,
                    selected = state.selectedSection == section,
                    profile = state.profile,
                    onClick = { onSelect(section) },
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
}

@Composable
private fun WorkspaceBottomTab(
    section: WorkspaceSection,
    selected: Boolean,
    profile: WorkspaceProfileIcon,
    onClick: () -> Unit,
    modifier: Modifier,
) {
    val label = stringResource(section.title)
    Box(
        modifier
            .heightIn(min = 54.dp)
            .testTag("workspaceTab-${section.name}")
            .selectable(selected = selected, role = Role.Tab, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(54.dp).clip(RoundedCornerShape(12.dp))
                .background(if (selected) WorkspaceSelected else WorkspaceSurface),
            contentAlignment = Alignment.Center,
        ) {
            if (section.icon != null) {
                Image(
                    painterResource(section.icon),
                    contentDescription = null,
                    modifier = Modifier.size(36.dp),
                    colorFilter = ColorFilter.tint(if (selected) WorkspaceText else WorkspaceSecondary),
                )
            } else {
                ProfileAvatar(profile)
            }
        }
    }
}

@Composable
private fun ProfileAvatar(profile: WorkspaceProfileIcon) {
    val avatarModifier = Modifier.size(36.dp).clip(CircleShape)
    when {
        profile.avatar != null -> Image(
            profile.avatar,
            contentDescription = null,
            modifier = avatarModifier,
            contentScale = ContentScale.Crop,
        )
        profile.initials.isNotBlank() -> Box(
            avatarModifier.background(WorkspaceSelected),
            contentAlignment = Alignment.Center,
        ) {
            Text(profile.initials, color = WorkspaceText, style = WorkspaceLabel)
        }
        else -> Image(
            painterResource(R.drawable.workspace_nav_profile),
            contentDescription = null,
            modifier = avatarModifier,
            colorFilter = ColorFilter.tint(WorkspaceSecondary),
        )
    }
}
