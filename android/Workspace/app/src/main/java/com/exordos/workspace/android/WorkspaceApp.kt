package com.exordos.workspace.android

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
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
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.error
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch

private const val PUBLIC_ORGANIZATION = "https://workspace.exordos.com"

private val ScreenColor = Color(0xFF1B1B1D)
private val SurfaceColor = Color.White.copy(alpha = 0.05f)
private val MutedText = Color(0xFF999999)
private val FieldLabelColor = Color(0xFF838383)
private val FieldExampleColor = Color(0xFF8D8D8D)
private val SubtleText = Color(0xFF707070)
private val DisabledButton = Color(0xFF4B4B4B)
private val AccentColor = Color(0xFFFF8438)
private val ErrorColor = Color(0xFFFF7373)
private val ControlShape = RoundedCornerShape(8.dp)
private val Inter = FontFamily(
    Font(R.font.inter_regular),
    Font(R.font.inter_medium, FontWeight.Medium),
)
private val Montserrat = FontFamily(Font(R.font.montserrat_regular))
private val BodyStyle = TextStyle(
    fontFamily = Inter,
    fontSize = 14.sp,
    lineHeight = 20.sp,
    platformStyle = PlatformTextStyle(includeFontPadding = false),
)
private val MediumStyle = BodyStyle.copy(fontWeight = FontWeight.Medium)
private val WorkspaceColors = darkColorScheme(
    background = ScreenColor,
    onBackground = Color.White,
    primary = AccentColor,
    onPrimary = ScreenColor,
    error = ErrorColor,
)

/** Открывает форму выбора организации и делегирует проверку адреса общему ядру. */
@Composable
fun WorkspaceApp(
    initialAddress: String = "",
    onOrganizationConfirmed: ((OrganizationCheck.Confirmed) -> Unit)? = null,
    checkOrganization: suspend (String) -> OrganizationCheck,
) {
    var address by rememberSaveable(initialAddress) { mutableStateOf(initialAddress) }
    var result by remember { mutableStateOf<OrganizationCheck?>(null) }
    var checking by remember { mutableStateOf(false) }
    var pendingCheck by remember { mutableStateOf<Job?>(null) }
    val scope = rememberCoroutineScope()
    val focusManager = LocalFocusManager.current
    val errorMessage = when (result) {
        OrganizationCheck.Failure.InvalidAddress -> stringResource(R.string.organization_invalid_address)
        OrganizationCheck.Failure.InvalidConfiguration -> stringResource(R.string.organization_invalid_configuration)
        OrganizationCheck.Failure.Unavailable -> stringResource(R.string.organization_unavailable)
        else -> null
    }
    val canSubmit = address.isNotBlank()

    fun updateAddress(newAddress: String) {
        pendingCheck?.cancel()
        address = newAddress
        result = null
        checking = false
    }

    fun submit() {
        if (!canSubmit) return

        focusManager.clearFocus()
        pendingCheck?.cancel()
        val submittedAddress = address
        result = null
        checking = true
        pendingCheck = scope.launch {
            val response = checkOrganization(submittedAddress)
            // Поздний ответ отменённой попытки не меняет состояние формы.
            ensureActive()
            result = response
            checking = false
            if (response is OrganizationCheck.Confirmed) {
                onOrganizationConfirmed?.invoke(response)
            }
        }
    }

    MaterialTheme(colorScheme = WorkspaceColors) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(ScreenColor)
                .safeDrawingPadding(),
            contentAlignment = Alignment.TopCenter,
        ) {
            Column(
                modifier = Modifier
                    .widthIn(max = 480.dp)
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(start = 20.dp, top = 40.dp, end = 20.dp, bottom = 20.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text(
                    text = stringResource(R.string.organization_sign_in_title),
                    modifier = Modifier.semantics { heading() },
                    color = Color.White,
                    style = MediumStyle.copy(fontSize = 16.sp),
                )
                Spacer(Modifier.height(64.dp))
                Text(
                    text = stringResource(R.string.organization_welcome),
                    modifier = Modifier.semantics { heading() },
                    color = Color.White,
                    textAlign = TextAlign.Center,
                    style = MediumStyle.copy(fontSize = 20.sp),
                )
                Spacer(Modifier.height(8.dp))
                Text(
                    text = stringResource(R.string.organization_intro),
                    modifier = Modifier.widthIn(max = 250.dp),
                    color = MutedText,
                    textAlign = TextAlign.Center,
                    style = BodyStyle,
                )
                Spacer(Modifier.height(64.dp))
                OrganizationAddress(address, ::updateAddress, errorMessage, ::submit)
                Spacer(Modifier.height(12.dp))
                OrganizationSubmit(canSubmit, ::submit)
                if (checking) {
                    OrganizationFeedback(
                        text = stringResource(R.string.organization_checking),
                        tag = "organizationChecking",
                        color = MutedText,
                    )
                }
                (result as? OrganizationCheck.Confirmed)?.let { organization ->
                    OrganizationFeedback(
                        text = organization.name,
                        tag = "organizationResult",
                        color = Color.White,
                    )
                    OrganizationFeedback(
                        text = organization.origin,
                        tag = "organizationOrigin",
                        color = MutedText,
                    )
                }
                Spacer(Modifier.height(12.dp))
                OrganizationAlternative {
                    focusManager.clearFocus()
                    updateAddress(PUBLIC_ORGANIZATION)
                }
            }
        }
    }
}

/** Показывает новое состояние проверки и даёт TalkBack прочитать его. */
@Composable
private fun OrganizationFeedback(text: String, tag: String, color: Color) {
    Spacer(Modifier.height(4.dp))
    Text(
        text = text,
        modifier = Modifier
            .fillMaxWidth()
            .testTag(tag)
            .semantics { liveRegion = LiveRegionMode.Polite },
        color = color,
        style = BodyStyle,
    )
}

/** Связывает подпись поля, ввод с URL-клавиатуры и ошибку проверки. */
@Composable
private fun OrganizationAddress(
    address: String,
    onAddressChange: (String) -> Unit,
    errorMessage: String?,
    onSubmit: () -> Unit,
) {
    val label = stringResource(R.string.organization_address_label)
    Column(Modifier.fillMaxWidth()) {
        Text(
            text = label,
            modifier = Modifier.clearAndSetSemantics {},
            color = FieldLabelColor,
            style = MediumStyle,
        )
        BasicTextField(
            value = address,
            onValueChange = onAddressChange,
            modifier = Modifier
                .fillMaxWidth()
                .testTag("organizationAddress")
                .semantics {
                    contentDescription = label
                    errorMessage?.let { error(it) }
                },
            singleLine = true,
            textStyle = BodyStyle.copy(color = Color.White),
            cursorBrush = SolidColor(AccentColor),
            keyboardOptions = KeyboardOptions(
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Uri,
                imeAction = ImeAction.Go,
            ),
            keyboardActions = KeyboardActions(onGo = { onSubmit() }),
            decorationBox = { input ->
                // Запас под поверхностью доводит высоту касания до 48 dp.
                Box(Modifier.padding(bottom = 8.dp)) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 40.dp)
                            .background(SurfaceColor, ControlShape)
                            .then(
                                if (errorMessage == null) Modifier
                                else Modifier.border(1.dp, ErrorColor, ControlShape),
                            )
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                        contentAlignment = Alignment.CenterStart,
                    ) {
                        if (address.isEmpty()) {
                            Text(
                                text = stringResource(R.string.organization_address_example),
                                modifier = Modifier.clearAndSetSemantics {},
                                color = FieldExampleColor,
                                style = BodyStyle,
                            )
                        }
                        input()
                    }
                }
            },
        )
        errorMessage?.let {
            Text(
                text = it,
                modifier = Modifier
                    .testTag("organizationError")
                    .semantics { liveRegion = LiveRegionMode.Polite },
                color = ErrorColor,
                style = BodyStyle,
            )
        }
    }
}

/** Показывает действие входа с областью касания высотой не меньше 48 dp. */
@Composable
private fun OrganizationSubmit(enabled: Boolean, onSubmit: () -> Unit) {
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .testTag("organizationSubmit")
            .clip(ControlShape)
            .clickable(enabled = enabled, role = Role.Button, onClick = onSubmit)
            .padding(bottom = 8.dp),
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 40.dp)
                .background(if (enabled) AccentColor else DisabledButton, ControlShape)
                .padding(horizontal = 16.dp, vertical = 6.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = stringResource(R.string.organization_sign_in_action),
                color = if (enabled) ScreenColor else SubtleText,
                textAlign = TextAlign.Center,
                style = MediumStyle,
            )
        }
    }
}

/** Предлагает заполнить адрес публичного сервера одним касанием. */
@Composable
private fun OrganizationAlternative(onSelect: () -> Unit) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        Row(
            modifier = Modifier.clearAndSetSemantics {},
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Spacer(Modifier.weight(1f).height(1.dp).background(Color.White.copy(alpha = 0.10f)))
            Text(
                text = stringResource(R.string.organization_or),
                color = SubtleText,
                style = BodyStyle,
            )
            Spacer(Modifier.weight(1f).height(1.dp).background(Color.White.copy(alpha = 0.10f)))
        }
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                text = stringResource(R.string.organization_public_intro),
                color = Color.White,
                style = BodyStyle.copy(fontFamily = Montserrat),
            )
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 52.dp)
                    .testTag("organizationPublic")
                    .clip(ControlShape)
                    .background(SurfaceColor)
                    .clickable(role = Role.Button, onClick = onSelect)
                    .padding(8.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Image(
                    painter = painterResource(R.drawable.organization_public),
                    contentDescription = null,
                    modifier = Modifier.size(36.dp),
                )
                Text(
                    text = stringResource(R.string.organization_public_name),
                    color = Color.White,
                    style = BodyStyle,
                )
            }
        }
    }
}
