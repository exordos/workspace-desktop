package com.exordos.workspace.android.mail

import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.exordos.workspace.android.R
import com.exordos.workspace.android.shell.WorkspaceAccent
import com.exordos.workspace.android.shell.WorkspaceBackground
import com.exordos.workspace.android.shell.WorkspaceBody
import com.exordos.workspace.android.shell.WorkspaceCaption
import com.exordos.workspace.android.shell.WorkspaceInput
import com.exordos.workspace.android.shell.WorkspaceLabel
import com.exordos.workspace.android.shell.WorkspaceSecondary
import com.exordos.workspace.android.shell.WorkspaceText

private val RecipientColors = listOf(Color(0xFF4B98E6), Color(0xFF8D6DFF), Color(0xFF26C038))
private val AddressSeparators = charArrayOf(',', ';', '\r', '\n')

/** Отдельно хранит уже добавленные чипы и адрес, который пользователь ещё вводит. */
data class MailRecipientInput(
    val addresses: List<String> = emptyList(),
    val input: String = "",
) {
    /** Сохраняет неполный ввод и превращает адреса из вставленного списка в чипы. */
    fun edit(text: String): MailRecipientInput {
        if (text.none { it in AddressSeparators }) return copy(input = text)
        return copy(input = text).commit()
    }

    /** Завершает ввод и убирает повторы внутри этого поля. */
    fun commit(): MailRecipientInput = MailRecipientInput(addressesForWrite())

    /** Сохраняет незавершённый адрес, даже если пользователь не нажал «Готово». */
    fun addressesForWrite(): List<String> {
        val added = input.split(*AddressSeparators).map(String::trim).filter(String::isNotEmpty)
        // Незавершённый ввод ведёт себя как добавление чипа. Правила проверки черновика остаются в Core.
        return if (added.isEmpty()) addresses else (addresses + added).distinctBy { it.lowercase() }
    }

    /** Удаляет только выбранный чип, оставляя незавершённый ввод. */
    fun remove(index: Int): MailRecipientInput = copy(addresses = addresses.filterIndexed { position, _ -> position != index })
}

/** Показывает адресное поле с нативной клавиатурой и переносом чипов. */
@Composable
internal fun MailRecipientField(
    @StringRes label: Int,
    tag: String,
    value: MailRecipientInput,
    enabled: Boolean,
    onChange: (MailRecipientInput) -> Unit,
) {
    val labelText = stringResource(label)
    val prompt = stringResource(R.string.mail_compose_address_hint)
    val focus = LocalFocusManager.current
    val accent = WorkspaceAccent
    var focused by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(8.dp)
    Column(Modifier.fillMaxWidth()) {
        Text(labelText, Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary, style = WorkspaceCaption)
        BasicTextField(
            value = value.input,
            onValueChange = { onChange(value.edit(it)) },
            modifier = Modifier.fillMaxWidth().testTag(tag).onFocusChanged { focused = it.isFocused }
                .semantics { contentDescription = labelText },
            enabled = enabled,
            singleLine = true,
            textStyle = WorkspaceBody.copy(color = if (enabled) WorkspaceText else WorkspaceSecondary),
            cursorBrush = SolidColor(accent),
            keyboardOptions = KeyboardOptions(
                capitalization = KeyboardCapitalization.None,
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Email,
                imeAction = ImeAction.Done,
            ),
            keyboardActions = KeyboardActions(onDone = {
                onChange(value.commit())
                focus.clearFocus()
            }),
            decorationBox = { input ->
                Box(
                    Modifier.fillMaxWidth().heightIn(min = 48.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    Box(
                        Modifier.fillMaxWidth().heightIn(min = 40.dp).background(WorkspaceInput, shape)
                            .then(if (focused) Modifier.border(1.dp, accent, shape) else Modifier)
                            .padding(horizontal = 8.dp, vertical = 6.dp),
                        contentAlignment = Alignment.CenterStart,
                    ) {
                        if (value.input.isEmpty()) {
                            Text(prompt, Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary, style = WorkspaceBody)
                        }
                        input()
                    }
                }
            },
        )
        if (value.addresses.isNotEmpty()) {
            FlowRow(
                Modifier.fillMaxWidth().padding(top = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                value.addresses.forEachIndexed { index, address ->
                    MailRecipientChip(address, index, enabled, "$tag-remove-$index") { onChange(value.remove(index)) }
                }
            }
        }
    }
}

/** Рисует капсулу вокруг имени и оставляет крестику отдельную область касания. */
@Composable
private fun MailRecipientChip(address: String, index: Int, enabled: Boolean, tag: String, onRemove: () -> Unit) {
    Row(
        Modifier.widthIn(max = 284.dp).drawBehind {
            val inset = 8.dp.toPx()
            val radius = size.height / 2f
            drawRoundRect(
                WorkspaceInput, Offset(0f, inset), Size(size.width, size.height - inset * 2f),
                CornerRadius(radius, radius),
            )
        }.padding(start = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.size(24.dp).background(RecipientColors[index % RecipientColors.size], CircleShape)
                .clearAndSetSemantics {},
            contentAlignment = Alignment.Center,
        ) {
            Text(address.take(1).uppercase(), color = WorkspaceBackground, style = WorkspaceCaption)
        }
        Text(address, Modifier.weight(1f, fill = false), color = WorkspaceText, style = WorkspaceCaption,
            maxLines = 1, overflow = TextOverflow.Ellipsis)
        IconButton(onClick = onRemove, enabled = enabled, modifier = Modifier.size(48.dp).testTag(tag)) {
            Icon(painterResource(R.drawable.mail_compose_close),
                contentDescription = stringResource(R.string.mail_compose_remove_recipient, address),
                modifier = Modifier.size(16.dp), tint = WorkspaceSecondary)
        }
    }
}

/** Оставляет нажатие по всей строке темы или тела и показывает фокус под полем темы. */
@Composable
internal fun MailComposerTextField(
    value: String,
    onChange: (String) -> Unit,
    @StringRes label: Int,
    enabled: Boolean,
    tag: String,
    singleLine: Boolean,
) {
    val labelText = stringResource(label)
    val accent = WorkspaceAccent
    val focus = LocalFocusManager.current
    var focused by remember { mutableStateOf(false) }
    BasicTextField(
        value = value,
        onValueChange = onChange,
        modifier = Modifier.fillMaxWidth().testTag(tag).onFocusChanged { focused = it.isFocused }
            .semantics { contentDescription = labelText },
        enabled = enabled,
        singleLine = singleLine,
        textStyle = WorkspaceBody.copy(color = if (enabled) WorkspaceText else WorkspaceSecondary),
        cursorBrush = SolidColor(accent),
        keyboardOptions = if (singleLine) KeyboardOptions(imeAction = ImeAction.Done) else KeyboardOptions.Default,
        keyboardActions = KeyboardActions(onDone = { focus.clearFocus() }),
        decorationBox = { input ->
            Box(
                Modifier.fillMaxWidth().heightIn(min = if (singleLine) 48.dp else 220.dp)
                    .padding(vertical = if (singleLine) 0.dp else 4.dp),
                contentAlignment = if (singleLine) Alignment.CenterStart else Alignment.TopStart,
            ) {
                if (value.isEmpty()) {
                    Text(labelText, Modifier.clearAndSetSemantics {}, color = WorkspaceSecondary, style = WorkspaceBody)
                }
                input()
                if (singleLine && focused) {
                    Box(Modifier.align(Alignment.BottomCenter).fillMaxWidth().size(1.dp).background(accent))
                }
            }
        },
    )
}

/** Даёт компактному текстовому действию отдельную Android область касания 48 dp. */
@Composable
internal fun MailComposerTextAction(
    label: String,
    enabled: Boolean,
    color: Color,
    tag: String,
    alignment: Alignment,
    stateHint: String? = null,
    onClick: () -> Unit,
) {
    Box(
        Modifier.defaultMinSize(minWidth = 48.dp, minHeight = 48.dp).testTag(tag)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .then(if (stateHint == null) Modifier else Modifier.semantics { stateDescription = stateHint }),
        contentAlignment = alignment,
    ) {
        Text(label, color = if (enabled) color else WorkspaceSecondary, style = WorkspaceLabel)
    }
}
