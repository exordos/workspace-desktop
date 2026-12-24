package com.exordos.workspace.android.shell

import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R

/** Четыре акцента из макета. Цвет текста подобран для фона разделов. */
internal enum class WorkspacePalette(val label: String, val swatch: Color, val foreground: Color) {
    Orange("Orange warm", Color(0xFFFF8438), Color(0xFFFF8438)),
    Cold("Blue cold", Color(0xFF3D5EFF), Color(0xFF94A7FF)),
    Mist("Blue mist", Color(0xFF7D9DDF), Color(0xFF7D9DDF)),
    Emerald("Emerald chat", Color(0xFF2ECF72), Color(0xFF2ECF72)),
}

internal data class WorkspaceAppearance(
    val palette: WorkspacePalette = WorkspacePalette.Orange,
    val unreadFirst: Boolean = false,
    val verticalFolders: Boolean = false,
    val compactRows: Boolean = false,
)

internal val LocalWorkspaceAppearance = staticCompositionLocalOf { WorkspaceAppearance() }
internal val LocalOpenWorkspaceAppearance = staticCompositionLocalOf<(() -> Unit)?> { null }

/** Открывает экран оформления из карточки активного профиля. */
@Composable
internal fun WorkspaceAppearanceEntry() {
    val open = LocalOpenWorkspaceAppearance.current ?: return
    TextButton(onClick = open, modifier = Modifier.testTag("workspaceAppearanceEntry")) {
        Text(stringResource(R.string.workspace_appearance))
    }
}

/** Сохраняет представление отдельно для каждого локального аккаунта. */
internal class WorkspaceAppearanceStore(context: Context) {
    private val values = context.getSharedPreferences("workspace_appearance", Context.MODE_PRIVATE)

    fun read(accountId: String): WorkspaceAppearance = WorkspaceAppearance(
        palette = WorkspacePalette.entries.firstOrNull {
            it.name == values.getString("$accountId.palette", null)
        } ?: WorkspacePalette.Orange,
        unreadFirst = values.getBoolean("$accountId.unreadFirst", false),
        verticalFolders = values.getBoolean("$accountId.verticalFolders", false),
        compactRows = values.getBoolean("$accountId.compactRows", false),
    )

    fun write(accountId: String, appearance: WorkspaceAppearance) {
        values.edit()
            .putString("$accountId.palette", appearance.palette.name)
            .putBoolean("$accountId.unreadFirst", appearance.unreadFirst)
            .putBoolean("$accountId.verticalFolders", appearance.verticalFolders)
            .putBoolean("$accountId.compactRows", appearance.compactRows)
            .apply()
    }
}

/** Редактирует только настройки одного аккаунта и применяет выбор сразу. */
@Composable
internal fun WorkspaceAppearanceScreen(
    appearance: WorkspaceAppearance,
    onChange: (WorkspaceAppearance) -> Unit,
    onBack: () -> Unit,
) {
    BackHandler(onBack = onBack)
    Column(Modifier.fillMaxSize().background(WorkspaceBackground).testTag("workspaceAppearance")) {
        WorkspaceSectionHeader(
            title = stringResource(R.string.workspace_appearance),
            leading = { TextButton(onClick = onBack) { Text(stringResource(R.string.workspace_appearance_back)) } },
        )
        Column(
            Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Column(Modifier.selectableGroup(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                AppearanceHeading(stringResource(R.string.workspace_appearance_palette))
                AppearancePalettes(appearance.palette) { onChange(appearance.copy(palette = it)) }
            }
            AppearanceChoice(
                stringResource(R.string.workspace_appearance_order), appearance.unreadFirst,
                stringResource(R.string.workspace_appearance_recent),
                stringResource(R.string.workspace_appearance_unread), "workspaceOrder",
            ) { onChange(appearance.copy(unreadFirst = it)) }
            AppearanceChoice(
                stringResource(R.string.workspace_appearance_folders), appearance.verticalFolders,
                stringResource(R.string.workspace_appearance_horizontal),
                stringResource(R.string.workspace_appearance_vertical), "workspaceFolders",
            ) { onChange(appearance.copy(verticalFolders = it)) }
            AppearanceChoice(
                stringResource(R.string.workspace_appearance_density), appearance.compactRows,
                stringResource(R.string.workspace_appearance_standard),
                stringResource(R.string.workspace_appearance_compact), "workspaceDensity",
            ) { onChange(appearance.copy(compactRows = it)) }
        }
    }
}

/** На узком экране или с крупным шрифтом каждая палитра получает всю ширину. */
@Composable
private fun AppearancePalettes(selected: WorkspacePalette, onSelect: (WorkspacePalette) -> Unit) {
    val shape = RoundedCornerShape(8.dp)
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val columns = if (maxWidth >= 304.dp && LocalDensity.current.fontScale <= 1.3f) 2 else 1
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            for (options in WorkspacePalette.entries.chunked(columns)) {
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    for (palette in options) {
                        val active = palette == selected
                        Row(
                            Modifier.weight(1f).heightIn(min = 48.dp)
                                .background(WorkspaceSurface, shape)
                                .then(if (active) Modifier.border(1.dp, palette.foreground, shape) else Modifier)
                                .testTag("workspacePalette-${palette.name}")
                                .selectable(active, role = Role.RadioButton, onClick = { onSelect(palette) })
                                .padding(horizontal = 12.dp),
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Box(Modifier.size(12.dp).background(palette.swatch, CircleShape))
                            Text(palette.label, color = WorkspaceText, style = WorkspaceBody)
                        }
                    }
                }
            }
        }
    }
}

/** Объявляет название группы для навигации TalkBack. */
@Composable
private fun AppearanceHeading(title: String) {
    Text(title, Modifier.semantics { heading() }, color = WorkspaceText, style = WorkspaceLabel)
}

/** Доступная группа из двух взаимоисключающих вариантов. */
@Composable
private fun AppearanceChoice(
    title: String,
    enabled: Boolean,
    off: String,
    on: String,
    tag: String,
    onSelect: (Boolean) -> Unit,
) {
    Column(Modifier.selectableGroup()) {
        AppearanceHeading(title)
        for ((value, label) in listOf(false to off, true to on)) {
            val selected = enabled == value
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp).testTag("$tag-$value")
                    .selectable(selected, role = Role.RadioButton, onClick = { onSelect(value) }),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                RadioButton(selected, onClick = null)
                Text(label, color = WorkspaceText, style = WorkspaceBody)
            }
        }
    }
}
