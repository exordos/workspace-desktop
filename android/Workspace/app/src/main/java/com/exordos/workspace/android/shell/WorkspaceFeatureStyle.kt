package com.exordos.workspace.android.shell

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.sp
import com.exordos.workspace.android.R

/** Удерживает поверхность 36–40 dp внутри отдельной области касания 48 dp. */
@Composable
internal fun WorkspaceToolbarButton(
    label: String,
    background: Color,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    surfaceSize: Dp = 40.dp,
    content: @Composable () -> Unit,
) {
    val shape = RoundedCornerShape(8.dp)
    Box(
        modifier.size(48.dp).clip(shape).clickable(role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(surfaceSize).background(background, shape),
            contentAlignment = Alignment.Center,
        ) { content() }
    }
}

internal val WorkspaceBackground = Color(0xFF1B1B1D)
internal val WorkspaceSurface = Color(0xFF333333)
internal val WorkspaceSelected = Color(0xFF4B4B4B)
internal val WorkspaceText = Color.White
internal val WorkspaceSecondary = Color(0xFF999999)
internal val WorkspaceAccent: Color
    @Composable get() = LocalWorkspaceAppearance.current.palette.foreground
internal val WorkspaceError = Color(0xFFFF7373)
internal val WorkspaceDivider = Color.White.copy(alpha = 0.10f)
internal val WorkspaceInput = Color.White.copy(alpha = 0.05f)
internal val WorkspaceFeatureColorScheme = darkColorScheme(
    background = WorkspaceBackground,
    onBackground = WorkspaceText,
    surface = WorkspaceSurface,
    onSurface = WorkspaceText,
    primary = WorkspacePalette.Orange.foreground,
    onPrimary = WorkspaceBackground,
    error = WorkspaceError,
)

internal val WorkspaceBody = TextStyle(
    fontFamily = FontFamily(Font(R.font.inter_regular), Font(R.font.inter_medium, FontWeight.Medium)),
    fontSize = 14.sp,
    lineHeight = 20.sp,
    platformStyle = PlatformTextStyle(includeFontPadding = false),
)
internal val WorkspaceLabel = WorkspaceBody.copy(fontWeight = FontWeight.Medium)
internal val WorkspaceCaption = WorkspaceBody.copy(fontSize = 12.sp)

/** Общий заголовок раздела с местом под действия по краям. */
@Composable
internal fun WorkspaceSectionHeader(
    title: String,
    leading: @Composable (() -> Unit)? = null,
    trailing: @Composable (() -> Unit)? = null,
) {
    Box(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 4.dp)) {
        Text(
            title,
            modifier = Modifier.align(Alignment.Center).padding(horizontal = 48.dp)
                .semantics { heading() },
            color = WorkspaceText,
            textAlign = TextAlign.Center,
            style = WorkspaceLabel.copy(fontSize = 16.sp),
        )
        leading?.let { Box(Modifier.align(Alignment.CenterStart)) { it() } }
        trailing?.let { Box(Modifier.align(Alignment.CenterEnd)) { it() } }
    }
}

/** Удерживает область касания высотой 48 dp вокруг поверхности поиска из макета. */
@Composable
internal fun WorkspaceSearchField(
    value: String,
    onValueChange: (String) -> Unit,
    label: String,
    modifier: Modifier = Modifier,
) {
    val focusManager = LocalFocusManager.current
    BasicTextField(
        value = value,
        onValueChange = onValueChange,
        modifier = modifier.fillMaxWidth().semantics { contentDescription = label },
        textStyle = WorkspaceBody.copy(color = WorkspaceText),
        cursorBrush = SolidColor(WorkspaceAccent),
        singleLine = true,
        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
        keyboardActions = KeyboardActions(onSearch = { focusManager.clearFocus() }),
        decorationBox = { input ->
            Box(Modifier.fillMaxWidth().heightIn(min = 48.dp), contentAlignment = Alignment.Center) {
                Row(
                    Modifier.fillMaxWidth().heightIn(min = 36.dp)
                        .background(WorkspaceInput, RoundedCornerShape(8.dp))
                        .padding(horizontal = 8.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Image(painterResource(R.drawable.workspace_search), contentDescription = null, modifier = Modifier.size(24.dp))
                    Box(Modifier.weight(1f)) {
                        if (value.isEmpty()) {
                            Text(
                                label,
                                modifier = Modifier.clearAndSetSemantics {},
                                color = WorkspaceSecondary,
                                style = WorkspaceBody,
                            )
                        }
                        input()
                    }
                }
            }
        },
    )
}
