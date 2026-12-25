package com.exordos.workspace.android.auth

import android.icu.text.BreakIterator
import androidx.annotation.StringRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.error
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceLabel

private const val OtpLength = 6
private val OtpCellGap = 6.dp

private val AuthSurface = Color(0xFF262628)
private val AuthBadgeSurface = Color(0xFF333333)
private val AuthInactive = Color(0xFF4B4B4B)
private val AuthDisabledText = Color(0xFFB8B8B8)
internal val AuthColors = darkColorScheme(
    background = Color(0xFF1B1B1D),
    onBackground = Color.White,
    primary = Color(0xFFFF8438),
    onPrimary = Color(0xFF1B1B1D),
    onSurfaceVariant = Color(0xFF999999),
    error = Color(0xFFFF7373),
)
private val AuthShape = RoundedCornerShape(8.dp)

internal data class AuthProject(val id: String, val name: String)

/** Собирает учётные данные. Пароль остаётся только в памяти текущей формы. */
@Composable
internal fun WorkspaceCredentialsScreen(
    organizationName: String,
    origin: String,
    initialLogin: String,
    busy: Boolean,
    @StringRes error: Int?,
    onSubmit: (String, String) -> Unit,
    onBack: () -> Unit,
) {
    var login by rememberSaveable(initialLogin) { mutableStateOf(initialLogin) }
    var password by remember { mutableStateOf("") }
    var showPassword by remember { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val enabled = login.isNotBlank() && password.isNotEmpty() && !busy

    fun submit() {
        if (enabled) {
            focus.clearFocus()
            onSubmit(login, password)
        }
    }

    val primaryAction: @Composable () -> Unit = {
        Button(onClick = ::submit, enabled = enabled, shape = AuthShape, modifier = Modifier.fillMaxWidth().testTag("authSubmit")) {
            Text(stringResource(R.string.organization_sign_in_action))
        }
    }
    AuthFrame(imePrimaryAction = primaryAction) { actionPinned ->
        Spacer(Modifier.height(28.dp))
        OrganizationBadge(organizationName, origin)
        Text(organizationName, color = MaterialTheme.colorScheme.onBackground,
            style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
        Text(origin, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Spacer(Modifier.height(24.dp))
        AuthField(
            label = stringResource(R.string.auth_login),
            value = login,
            onValueChange = { login = it },
            tag = "authLogin",
            keyboardType = KeyboardType.Email,
            autofillType = ContentType.Username,
        )
        AuthField(
            label = stringResource(R.string.auth_password),
            value = password,
            onValueChange = { password = it },
            tag = "authPassword",
            keyboardType = KeyboardType.Password,
            autofillType = ContentType.Password,
            visualTransformation = if (showPassword) VisualTransformation.None else PasswordVisualTransformation(),
            onDone = ::submit,
            trailing = {
                TextButton(onClick = { showPassword = !showPassword }) {
                    Text(stringResource(if (showPassword) R.string.auth_hide_password else R.string.auth_show_password))
                }
            },
        )
        AuthStatus(busy, error)
        if (!actionPinned) primaryAction()
        AuthBack(onBack, R.string.auth_back_to_organization)
    }
}

/** Принимает шестизначный код через одно поле нативной цифровой клавиатуры. */
@Composable
internal fun WorkspaceOtpScreen(
    busy: Boolean,
    @StringRes error: Int?,
    onSubmit: (String) -> Unit,
    onBack: () -> Unit,
) {
    var otp by remember { mutableStateOf(TextFieldValue()) }
    val focus = LocalFocusManager.current
    val enabled = otp.text.length == OtpLength && !busy

    fun submit() {
        if (enabled) {
            focus.clearFocus()
            onSubmit(otp.text)
        }
    }

    AuthFrame {
        Column(
            modifier = Modifier.fillMaxWidth().padding(top = 52.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(
                stringResource(R.string.auth_otp_title),
                modifier = Modifier.semantics { heading() },
                style = WorkspaceLabel.copy(fontSize = 20.sp),
            )
            Spacer(Modifier.height(8.dp))
            Text(
                text = stringResource(R.string.auth_otp_hint),
                modifier = Modifier.widthIn(max = 305.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = WorkspaceBody,
                textAlign = TextAlign.Center,
            )
            Spacer(Modifier.height(44.dp))
            OtpField(
                value = otp,
                onValueChange = { otp = it.onlyOtpDigits() },
                invalid = error == R.string.auth_invalid_otp,
                onDone = ::submit,
            )
            Spacer(Modifier.height(24.dp))
            AuthStatus(busy, error)
            Button(
                onClick = ::submit,
                enabled = enabled,
                shape = AuthShape,
                colors = ButtonDefaults.buttonColors(
                    disabledContainerColor = AuthInactive,
                    disabledContentColor = AuthDisabledText,
                ),
                modifier = Modifier.fillMaxWidth().testTag("authOtpSubmit"),
            ) {
                Text(stringResource(R.string.auth_otp_submit), style = WorkspaceLabel)
            }
        }
        AuthBack(onBack, R.string.auth_back_to_credentials)
    }
}

/** Показывает только проекты, которые вернул IAM для текущей попытки. */
@Composable
internal fun WorkspaceProjectsScreen(
    projects: List<AuthProject>,
    busy: Boolean,
    @StringRes error: Int?,
    onSelect: (String) -> Unit,
    onBack: () -> Unit,
) {
    AuthFrame {
        Column(
            modifier = Modifier.fillMaxWidth().padding(top = 28.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                stringResource(R.string.auth_project_title),
                modifier = Modifier.semantics { heading() },
                style = WorkspaceLabel.copy(fontSize = 16.sp),
            )
            Text(
                text = stringResource(R.string.auth_project_hint),
                modifier = Modifier.widthIn(max = 295.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = WorkspaceBody,
                textAlign = TextAlign.Center,
            )
        }
        Column(
            modifier = Modifier.fillMaxWidth().padding(top = 28.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = stringResource(R.string.auth_projects_group),
                modifier = Modifier.padding(bottom = 4.dp).semantics { heading() },
                style = WorkspaceLabel.copy(fontSize = 16.sp),
            )
            projects.forEach { project ->
                AuthProjectRow(project, enabled = !busy, onClick = { onSelect(project.id) })
            }
            AuthStatus(busy, error)
            Button(
                onClick = onBack,
                shape = AuthShape,
                colors = ButtonDefaults.buttonColors(
                    containerColor = AuthBadgeSurface,
                    contentColor = MaterialTheme.colorScheme.primary,
                ),
                modifier = Modifier.fillMaxWidth().testTag("authProjectBack"),
            ) {
                Text(stringResource(R.string.auth_back_to_credentials), style = WorkspaceLabel)
            }
        }
    }
}

/** Показывает имя и короткий ID, а буква помогает отличить карточку проекта. */
@Composable
private fun AuthProjectRow(project: AuthProject, enabled: Boolean, onClick: () -> Unit) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .clip(AuthShape)
            .background(AuthSurface)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .testTag("authProject-${project.id}")
            .padding(8.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            modifier = Modifier.size(36.dp).background(AuthBadgeSurface, AuthShape).clearAndSetSemantics {},
            contentAlignment = Alignment.Center,
        ) {
            Text(remember(project.name) { authInitial(project.name) }, style = WorkspaceLabel)
        }
        Column(Modifier.weight(1f)) {
            Text(project.name, style = WorkspaceBody)
            Text(
                text = stringResource(R.string.auth_project_identifier, project.id.takeLast(8)),
                style = WorkspaceCaption,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** Показывает знак публичной организации и нейтральное представление остальных. */
@Composable
private fun OrganizationBadge(name: String, origin: String) {
    Box(
        modifier = Modifier.size(116.dp).background(AuthSurface, RoundedCornerShape(12.dp)),
        contentAlignment = Alignment.Center,
    ) {
        if (origin == "https://workspace.exordos.com") {
            Image(
                painter = painterResource(R.drawable.organization_public),
                contentDescription = null,
                modifier = Modifier.size(84.dp),
            )
        } else {
            Text(remember(name) { authInitial(name) }, style = MaterialTheme.typography.headlineLarge)
        }
    }
}

/** Берёт первый видимый символ целиком, включая составные эмодзи. */
private fun authInitial(name: String): String {
    val trimmed = name.trim()
    if (trimmed.isEmpty()) return ""
    val characters = BreakIterator.getCharacterInstance()
    characters.setText(trimmed)
    return trimmed.substring(0, characters.next()).uppercase()
}

/** Оставляет цифры и переносит границы выделения после удаления лишних символов. */
private fun TextFieldValue.onlyOtpDigits(): TextFieldValue {
    val digits = text.filter { it in '0'..'9' }.take(OtpLength)
    if (digits == text) return this

    fun digitOffset(offset: Int): Int = text.take(offset).count { it in '0'..'9' }.coerceAtMost(OtpLength)

    return TextFieldValue(digits, TextRange(digitOffset(selection.start), digitOffset(selection.end)))
}

/** Наблюдает короткое касание после штатного поля, сохраняя прокрутку и меню долгого нажатия. */
private suspend fun AwaitPointerEventScope.awaitOtpTapX(): Float? {
    val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Final)
    var finger = down
    while (finger.pressed) {
        val event = awaitPointerEvent(PointerEventPass.Final)
        finger = event.changes.singleOrNull { it.id == down.id } ?: return null
        if (event.changes.any { it.id != down.id && it.pressed } ||
            (finger.position - down.position).getDistance() > viewConfiguration.touchSlop
        ) return null
    }
    return finger.position.x.takeIf { finger.uptimeMillis - down.uptimeMillis < viewConfiguration.longPressTimeoutMillis }
}

/** Рисует ячейки из макета поверх одного поля ввода и одной точки фокуса. */
@Composable
private fun OtpField(
    value: TextFieldValue,
    onValueChange: (TextFieldValue) -> Unit,
    invalid: Boolean,
    onDone: () -> Unit,
) {
    val label = stringResource(R.string.auth_otp_title)
    val validation = if (invalid) stringResource(R.string.auth_invalid_otp) else null
    var focused by remember { mutableStateOf(false) }
    val activeIndex = value.selection.min.takeIf { focused && it < OtpLength }
    val latestValue by rememberUpdatedState(value)
    val changeValue by rememberUpdatedState(onValueChange)
    val layoutDirection = LocalLayoutDirection.current
    val accent = MaterialTheme.colorScheme.primary
    val errorColor = MaterialTheme.colorScheme.error
    // Рамка и каретка рисуются в ячейках. Штатные ручки привязаны к невидимому полю.
    val selectionColors = TextSelectionColors(handleColor = Color.Transparent, backgroundColor = Color.Transparent)
    CompositionLocalProvider(LocalTextSelectionColors provides selectionColors) {
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            modifier = Modifier.fillMaxWidth().testTag("authOtp").onFocusChanged { focused = it.isFocused }
                .pointerInput(layoutDirection) {
                    val gap = OtpCellGap.roundToPx()
                    awaitEachGesture {
                        val x = awaitOtpTapX() ?: return@awaitEachGesture
                        val fromStart = if (layoutDirection == LayoutDirection.Ltr) x else size.width - x
                        val step = (size.width + gap).toFloat() / OtpLength
                        val current = latestValue
                        val index = ((fromStart + gap / 2f) / step).toInt().coerceIn(0, current.text.length)
                        // Нажатие на введённую цифру выделяет её целиком для замены следующим вводом.
                        val selection = TextRange(index, (index + 1).coerceAtMost(current.text.length))
                        changeValue(current.copy(selection = selection))
                    }
                }
                .semantics {
                    contentDescription = label
                    validation?.let { error(it) }
                },
            singleLine = true,
            textStyle = WorkspaceLabel.copy(fontSize = 20.sp, color = Color.Transparent),
            cursorBrush = SolidColor(Color.Transparent),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword, imeAction = ImeAction.Go),
            keyboardActions = KeyboardActions(onGo = { onDone() }),
            decorationBox = { input ->
                Box {
                    Row(
                        modifier = Modifier.clearAndSetSemantics {},
                        horizontalArrangement = Arrangement.spacedBy(OtpCellGap),
                    ) {
                        repeat(OtpLength) { index ->
                            val active = index == activeIndex
                            val outline = when {
                                active -> accent
                                invalid -> errorColor
                                else -> Color.Transparent
                            }
                            val digit = value.text.getOrNull(index)
                            Box(
                                modifier = Modifier.weight(1f).heightIn(min = 59.dp)
                                    .background(AuthSurface, AuthShape).border(1.dp, outline, AuthShape)
                                    .padding(vertical = 8.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    if (active && value.selection.collapsed) {
                                        Box(Modifier.size(1.dp, 24.dp).background(MaterialTheme.colorScheme.onBackground))
                                    }
                                    if (digit != null) {
                                        Text(digit.toString(), style = WorkspaceLabel.copy(fontSize = 20.sp))
                                    }
                                }
                            }
                        }
                    }
                    Box(Modifier.matchParentSize(), contentAlignment = Alignment.CenterStart) { input() }
                }
            },
        )
    }
}

@Composable
private fun AuthFrame(
    imePrimaryAction: (@Composable () -> Unit)? = null,
    content: @Composable ColumnScope.(actionPinned: Boolean) -> Unit,
) {
    MaterialTheme(colorScheme = AuthColors) {
        CompositionLocalProvider(LocalContentColor provides MaterialTheme.colorScheme.onBackground) {
            val actionPinned = imePrimaryAction != null && WindowInsets.ime.getBottom(LocalDensity.current) > 0
            Box(
                modifier = Modifier.fillMaxSize().background(AuthColors.background).safeDrawingPadding(),
                contentAlignment = Alignment.TopCenter,
            ) {
                Column(
                    modifier = Modifier.widthIn(max = 480.dp).fillMaxWidth()
                        .then(if (actionPinned) Modifier.fillMaxHeight() else Modifier),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Column(
                        modifier = Modifier.fillMaxWidth().then(if (actionPinned) Modifier.weight(1f) else Modifier)
                            .verticalScroll(rememberScrollState())
                            .padding(start = 20.dp, top = 40.dp, end = 20.dp, bottom = 20.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Text(
                            text = stringResource(R.string.organization_sign_in_title),
                            modifier = Modifier.semantics { heading() },
                            color = MaterialTheme.colorScheme.onBackground,
                            style = MaterialTheme.typography.titleMedium,
                        )
                        content(actionPinned)
                    }
                    if (actionPinned) {
                        // Держим основное действие над клавиатурой, пока поля можно прокручивать.
                        Box(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp)) {
                            imePrimaryAction?.invoke()
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AuthField(
    label: String,
    value: String,
    onValueChange: (String) -> Unit,
    tag: String,
    keyboardType: KeyboardType,
    autofillType: ContentType? = null,
    visualTransformation: VisualTransformation = VisualTransformation.None,
    onDone: (() -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(label, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Row(
            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).background(AuthSurface, AuthShape).padding(horizontal = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BasicTextField(
                value = value,
                onValueChange = onValueChange,
                modifier = Modifier.weight(1f).testTag(tag).semantics {
                    contentDescription = label
                    autofillType?.let { contentType = it }
                },
                singleLine = true,
                textStyle = MaterialTheme.typography.bodyMedium.copy(color = Color.White),
                cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                visualTransformation = visualTransformation,
                keyboardOptions = KeyboardOptions(
                    keyboardType = keyboardType,
                    imeAction = if (onDone == null) ImeAction.Next else ImeAction.Go,
                    autoCorrectEnabled = false,
                ),
                keyboardActions = KeyboardActions(onGo = { onDone?.invoke() }),
            )
            trailing?.invoke()
        }
    }
}

@Composable
private fun AuthStatus(busy: Boolean, @StringRes error: Int?) {
    val message = when {
        error != null -> stringResource(error)
        busy -> stringResource(R.string.auth_wait)
        else -> null
    }
    message?.let {
        Text(
            text = it,
            modifier = Modifier.fillMaxWidth().testTag("authStatus").semantics { liveRegion = LiveRegionMode.Polite },
            color = if (error == null) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.error,
        )
    }
}

@Composable
private fun AuthBack(onClick: () -> Unit, @StringRes label: Int) {
    OutlinedButton(onClick = onClick, modifier = Modifier.fillMaxWidth(), shape = AuthShape) {
        Text(stringResource(label))
    }
}
