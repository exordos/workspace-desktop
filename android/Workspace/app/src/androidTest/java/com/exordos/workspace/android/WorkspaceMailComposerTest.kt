package com.exordos.workspace.android

import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Color
import android.os.ParcelFileDescriptor
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.unit.dp
import androidx.core.view.WindowCompat
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.mail.MailComposeText
import com.exordos.workspace.android.mail.MailRecipientInput
import com.exordos.workspace.android.mail.MailSenderOption
import com.exordos.workspace.android.mail.WorkspaceMailCompose
import com.exordos.workspace.android.mail.WorkspaceMailDraftAttachmentCard
import com.exordos.workspace.android.shell.WorkspacePresentation
import com.exordos.workspace.android.shell.WorkspaceSection
import com.exordos.workspace.android.shell.WorkspaceShell
import com.exordos.workspace.android.shell.WorkspaceShellState
import java.io.File
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.WorkspaceAttachmentInfo

@RunWith(AndroidJUnit4::class)
class WorkspaceMailComposerTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun commitsRecipientsHidesCopiesAndRequiresRecipientAndBody() {
        var value by mutableStateOf(MailComposeText())
        var sent: MailComposeText? = null
        openEditor {
            WorkspaceMailCompose(
                value, Senders.take(1), "a", true, false, null,
                onValueChange = { value = it }, onSender = {},
                onSave = null, onSend = { sent = value }, onBack = {},
            )
        }

        compose.onNodeWithTag("mailComposeCc").assertDoesNotExist()
        compose.onNodeWithTag("mailComposeSender").assertDoesNotExist()
        compose.onNodeWithTag("mailComposeSend").assertIsNotEnabled()
        compose.onNodeWithTag("mailComposeReadinessHint").assertDoesNotExist()
        compose.onNodeWithTag("mailComposeTo").performTextInput(",;")
        compose.onNodeWithTag("mailComposeSend").assertIsNotEnabled()
        compose.onNodeWithTag("mailComposeTo").performTextInput("team@example.test, qa@example.test; TEAM@example.test")
        compose.onNodeWithTag("mailComposeTo-remove-0").assertIsDisplayed()
        compose.onNodeWithTag("mailComposeTo-remove-1").assertIsDisplayed()
        compose.onNodeWithTag("mailComposeTo-remove-2").assertDoesNotExist()
        compose.onNodeWithTag("mailComposeSend").assertIsNotEnabled()
        compose.onNodeWithTag("mailComposeReadinessHint").assertIsDisplayed()
        compose.onNodeWithTag("mailComposeTo-remove-0").performClick()
        compose.onNodeWithTag("mailComposeTo-remove-0").performClick()
        compose.onNodeWithTag("mailComposeCopies").performClick()
        val copyField = compose.onNodeWithTag("mailComposeCc").performScrollTo()
        copyField.performTextInput("copy@example.test")
        copyField.performImeAction()
        compose.onNodeWithTag("mailComposeCc-remove-0").assertIsDisplayed()
        compose.onNodeWithTag("mailComposeCopies").performClick()
        compose.onNodeWithTag("mailComposeCc").assertDoesNotExist()
        compose.onNodeWithTag("mailComposeBody").performScrollTo().performTextInput("   ")
        compose.onNodeWithTag("mailComposeSend").assertIsNotEnabled()
        compose.onNodeWithTag("mailComposeBody").performTextInput("Готово.")
        compose.onNodeWithTag("mailComposeSend").assertIsEnabled().performClick()
        compose.runOnIdle {
            assertEquals(listOf("copy@example.test"), sent?.recipientAddresses())
            assertEquals("   Готово.", sent?.body)
        }
    }

    @Test
    fun keepsSavedDraftAndEditsDuringExitAndOnlyChecksUnknownSend() {
        val original = MailComposeText(
            to = MailRecipientInput(listOf("team@example.test")),
            bcc = MailRecipientInput(listOf("archive@example.test")),
            body = "Черновик",
        )
        var value by mutableStateOf(original)
        var checking by mutableStateOf(false)
        var saved: MailComposeText? = null
        var checks = 0
        var closes = 0
        openEditor {
            WorkspaceMailCompose(
                value, Senders, "a", false, false, null,
                onValueChange = { value = it }, onSender = {},
                onSave = if (checking) null else { { saved = value } },
                onSend = { checks++ }, onBack = { closes++ },
                locked = checking, checkingSend = checking,
                confirmLeave = value != original, uncertainExit = checking, hasSavedDraft = true,
            )
        }
        compose.onNodeWithTag("mailComposeBcc-remove-0").assertIsDisplayed()
        compose.onNodeWithTag("mailComposeBody").performScrollTo().performClick().performTextInput(" правка")
        compose.onNodeWithTag("mailComposeBack").performClick()
        val leaveMessage = InstrumentationRegistry.getInstrumentation().targetContext
            .getString(R.string.mail_compose_saved_leave_description)
        compose.onNodeWithText(leaveMessage)
            .assertIsDisplayed()
        compose.onNodeWithTag("workspaceLeaveContinue").performClick()
        compose.onNodeWithTag("mailComposeBody").assertTextContains("правка", substring = true)
        compose.onNodeWithTag("mailComposeBack").performClick()
        compose.onNodeWithTag("workspaceLeaveSave").performClick()
        compose.runOnIdle {
            assertEquals(value, saved)
            assertEquals(0, closes)
            checking = true
            value = MailComposeText()
        }
        compose.onNodeWithTag("mailComposeBody").assertIsNotEnabled()
        compose.onNodeWithTag("mailComposeSave").assertDoesNotExist()
        compose.onNodeWithTag("mailComposeSend").assertIsEnabled().performClick()
        compose.runOnIdle { assertEquals(1, checks) }
    }

    @Test
    fun showsCompactAttachmentsAndKeepsSaveAndRemoveActions() {
        var saves = 0
        var removes = 0
        openEditor {
            WorkspaceMailCompose(
                MailComposeText(), Senders.take(1), "a", true, false, null,
                onValueChange = {}, onSender = {},
                onSave = null, onSend = null, onBack = {},
                attachments = { Attachments({ saves++ }, { removes++ }) },
            )
        }
        compose.onNodeWithTag("mailDraftAttachment-attachment").performClick()
        compose.onNodeWithTag("mailSaveAttachment-attachment").performClick()
        compose.onNodeWithTag("mailRemoveAttachment-attachment").performClick()
        compose.runOnIdle {
            assertEquals(1, saves)
            assertEquals(1, removes)
        }
    }

    @Test
    fun capturesComposerWithImeAttachmentsAndVerification() {
        val arguments = InstrumentationRegistry.getArguments()
        if (arguments.getString("captureMailComposer") != "true") return
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        fun shell(command: String): String =
            ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand(command))
                .bufferedReader().use { it.readText().trim() }

        val setting = "show_ime_with_hard_keyboard"
        val previous = shell("settings get secure $setting")
        try {
            shell("settings put secure $setting 1")
            val imeVisible = AtomicBoolean()
            var value by mutableStateOf(MailComposeText())
            var state by mutableStateOf("new")
            var sender by mutableStateOf("a")
            openEditor {
                val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
                SideEffect { imeVisible.set(keyboard > 0) }
                WorkspaceMailCompose(
                    value, Senders, sender, state == "new", false,
                    if (state == "check") "Результат отправки пока неизвестен" else null,
                    onValueChange = { value = it }, onSender = { sender = it },
                    onSave = if (state == "check") null else ({}), onSend = {}, onBack = {},
                    locked = state == "check", checkingSend = state == "check",
                    confirmLeave = state != "check" && value != MailComposeText(),
                    uncertainExit = state == "check",
                    onAttach = {}, onAttachImage = {}, hasSavedDraft = state == "files",
                    attachments = { if (state == "files") Attachments({}, {}) },
                )
            }
            capture("empty")
            compose.onNodeWithTag("mailComposeSender").performClick()
            capture("senders")
            compose.onNodeWithTag("mailComposeSender-a").performClick()
            compose.onNodeWithTag("mailComposeTo").performClick().performTextInput("team@example.test")
            compose.waitUntil(5_000) { imeVisible.get() }
            compose.onNodeWithTag("mailComposeSend").assertIsDisplayed().assertIsNotEnabled()
            capture("ime-recipient")
            compose.onNodeWithTag("mailComposeBody").performScrollTo().performClick()
                .performTextInput("Проверяем отображение черновика.")
            compose.waitUntil(5_000) { imeVisible.get() }
            compose.onNodeWithTag("mailComposeSend").assertIsDisplayed().assertIsEnabled()
            capture("ime-body")
            shell("input keyevent 4")
            compose.waitUntil(5_000) { !imeVisible.get() }
            compose.runOnIdle {
                value = value.copy(
                    to = MailRecipientInput(listOf("team@example.test", "qa@example.test", "design@example.test")),
                    cc = MailRecipientInput(listOf("copy@example.test")),
                    bcc = MailRecipientInput(listOf("archive@example.test")),
                    subject = "Дизайн-ревью Workspace",
                )
                state = "files"
            }
            compose.onNodeWithTag("mailComposeTo").performScrollTo()
            capture("filled")
            compose.onNodeWithTag("mailComposeCopies").performClick()
            capture("copies")
            compose.onNodeWithTag("mailComposeBack").performClick()
            capture("leave")
            compose.onNodeWithTag("workspaceLeaveContinue").performClick()
            compose.runOnIdle { state = "check" }
            capture("check")
        } finally {
            if (previous in listOf("0", "1")) shell("settings put secure $setting $previous")
            else shell("settings delete secure $setting")
        }
    }

    private fun openEditor(content: @Composable () -> Unit) {
        compose.runOnIdle {
            WindowCompat.setDecorFitsSystemWindows(compose.activity.window, false)
            compose.activity.window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }
        compose.setContent {
            val context = LocalContext.current
            val configuration = Configuration(LocalConfiguration.current).apply { setLocale(Locale.forLanguageTag("ru-RU")) }
            CompositionLocalProvider(
                LocalConfiguration provides configuration,
                LocalContext provides context.createConfigurationContext(configuration),
            ) {
                WorkspaceShell(
                    WorkspaceShellState(
                        WorkspacePresentation("mail-composer-fixture", 1UL, 1),
                        WorkspaceSection.Mail,
                        setOf(WorkspaceSection.Mail),
                        showBottomBar = false,
                    ),
                    onSectionSelected = {},
                ) { content() }
            }
        }
    }

    @Composable
    private fun Attachments(onSave: () -> Unit, onRemove: () -> Unit) {
        LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            item {
                WorkspaceMailDraftAttachmentCard(
                    WorkspaceAttachmentInfo("attachment", "workspace.pdf", "application/pdf", 1_400_000uL),
                    enabled = true, onSave = onSave, onRemove = onRemove,
                )
            }
            item {
                WorkspaceMailDraftAttachmentCard(
                    WorkspaceAttachmentInfo("second", "agenda.pdf", "application/pdf", 245_000uL),
                    enabled = true, onSave = {}, onRemove = {},
                )
            }
        }
    }

    private fun capture(name: String) {
        compose.waitForIdle()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        compose.waitUntil(5_000) {
            val screen = instrumentation.uiAutomation.takeScreenshot() ?: return@waitUntil false
            try {
                Color.red(screen.getPixel(8, screen.height / 3)) < 100
            } finally {
                screen.recycle()
            }
        }
        val directory = requireNotNull(instrumentation.targetContext.getExternalFilesDir(null))
        val image = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
        try {
            File(directory, "mail-compose-after-$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        } finally {
            image.recycle()
        }
    }

    companion object {
        private val Senders = listOf(MailSenderOption("a", "fixture-a@example.test"), MailSenderOption("b", "fixture-b@example.test"))
    }
}
