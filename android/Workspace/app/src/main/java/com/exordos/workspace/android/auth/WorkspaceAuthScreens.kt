package com.exordos.workspace.android.auth

import androidx.annotation.StringRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R

private val AuthSurface = Color(0xFF262628)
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
    var otp by remember { mutableStateOf("") }
    val focus = LocalFocusManager.current
    val enabled = otp.length == 6 && !busy

    fun submit() {
        if (enabled) {
            focus.clearFocus()
            onSubmit(otp)
        }
    }

    AuthFrame {
        Spacer(Modifier.height(36.dp))
        Text(stringResource(R.string.auth_otp_title), style = MaterialTheme.typography.titleLarge)
        Text(
            text = stringResource(R.string.auth_otp_hint),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(24.dp))
        OtpField(
            value = otp,
            onValueChange = { otp = it.filter { char -> char in '0'..'9' }.take(6) },
            onDone = ::submit,
        )
        AuthStatus(busy, error)
        Button(onClick = ::submit, enabled = enabled, shape = AuthShape, modifier = Modifier.fillMaxWidth().testTag("authOtpSubmit")) {
            Text(stringResource(R.string.auth_otp_submit))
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
        Spacer(Modifier.height(28.dp))
        Text(stringResource(R.string.auth_project_title), style = MaterialTheme.typography.titleLarge)
        Text(
            text = stringResource(R.string.auth_project_hint),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(20.dp))
        projects.forEach { project ->
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 56.dp)
                    .background(AuthSurface, AuthShape)
                    .clickable(enabled = !busy, role = Role.Button) { onSelect(project.id) }
                    .testTag("authProject-${project.id}")
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.Center,
            ) {
                Text(project.name)
                Text(
                    text = stringResource(R.string.auth_project_identifier, project.id.takeLast(8)),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        AuthStatus(busy, error)
        AuthBack(onBack, R.string.auth_back_to_credentials)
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
            Text(name.trim().take(1).uppercase(), style = MaterialTheme.typography.headlineLarge)
        }
    }
}

/** Рисует ячейки из макета поверх одного поля ввода и одной точки фокуса. */
@Composable
private fun OtpField(value: String, onValueChange: (String) -> Unit, onDone: () -> Unit) {
    val label = stringResource(R.string.auth_otp_title)
    BasicTextField(
        value = value,
        onValueChange = onValueChange,
        modifier = Modifier.fillMaxWidth().testTag("authOtp").semantics { contentDescription = label },
        singleLine = true,
        textStyle = MaterialTheme.typography.titleLarge.copy(color = Color.Transparent),
        cursorBrush = SolidColor(Color.Transparent),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword, imeAction = ImeAction.Go),
        keyboardActions = KeyboardActions(onGo = { onDone() }),
        decorationBox = { input ->
            Box {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    repeat(6) { index ->
                        Box(
                            modifier = Modifier.weight(1f).heightIn(min = 56.dp).background(AuthSurface, AuthShape),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = value.getOrNull(index)?.toString().orEmpty(),
                                style = MaterialTheme.typography.titleLarge,
                            )
                        }
                    }
                }
                Box(Modifier.matchParentSize(), contentAlignment = Alignment.CenterStart) { input() }
            }
        },
    )
}

@Composable
private fun AuthFrame(
    imePrimaryAction: (@Composable () -> Unit)? = null,
    content: @Composable ColumnScope.(actionPinned: Boolean) -> Unit,
) {
    MaterialTheme(colorScheme = AuthColors) {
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
