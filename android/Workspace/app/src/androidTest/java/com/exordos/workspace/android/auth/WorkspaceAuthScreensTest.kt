package com.exordos.workspace.android.auth

import android.graphics.Bitmap
import android.os.ParcelFileDescriptor
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imeAnimationTarget
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.core.view.WindowCompat
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.concurrent.atomic.AtomicReference
import uniffi.workspace_android.OwnProfileDetails
import uniffi.workspace_android.OwnProfilePresence

@RunWith(AndroidJUnit4::class)
class WorkspaceAuthScreensTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    @OptIn(ExperimentalLayoutApi::class)
    fun credentialsRequireBothFields() = withSoftKeyboard {
        configureEdgeToEdgeWindow()
        var receivedLogin: String? = null
        var passwordLength = 0
        val ime = AtomicReference(ImeFrame(0, 0))
        compose.setContent {
            val density = LocalDensity.current
            val current = WindowInsets.ime.getBottom(density)
            val target = WindowInsets.imeAnimationTarget.getBottom(density)
            SideEffect { ime.set(ImeFrame(current, target)) }
            WorkspaceCredentialsScreen(
                organizationName = "Частная организация",
                origin = "https://demo.example",
                initialLogin = "",
                busy = false,
                error = null,
                onSubmit = { login, password ->
                    receivedLogin = login
                    passwordLength = password.length
                },
                onBack = {},
            )
        }

        compose.onNodeWithTag("authSubmit").assertIsNotEnabled()
        assertPaintedWhite(compose.onNodeWithText("Ч", useUnmergedTree = true))
        captureAuthScreen("auth-credentials-private")
        val login = compose.onNodeWithTag("authLogin")
        login.assertIsDisplayed().performTouchInput { click() }
        login.assertIsFocused()
        awaitSettledIme(ime)
        login.performTextInput("user@example.test")
        compose.onNodeWithTag("authSubmit").assertIsNotEnabled()
        awaitSettledIme(ime)
        val password = compose.onNodeWithTag("authPassword")
        password.performScrollTo()
        assertAboveKeyboard("authPassword", awaitSettledIme(ime))
        password.performTouchInput { click() }
        password.assertIsFocused()
        password.performTextInput("fixture-password")
        assertAboveKeyboard("authSubmit", awaitSettledIme(ime))
        compose.onNodeWithTag("authSubmit").assertIsEnabled().performTouchInput { click() }
        compose.runOnIdle {
            assertEquals("user@example.test", receivedLogin)
            assertEquals(16, passwordLength)
        }
    }

    private data class ImeFrame(val currentBottom: Int, val targetBottom: Int) {
        val settled: Boolean get() = currentBottom > 0 && currentBottom == targetBottom
    }

    /** Ждёт реальный положительный отступ IME и совпадение с конечной позицией анимации. */
    private fun awaitSettledIme(ime: AtomicReference<ImeFrame>): ImeFrame {
        compose.waitUntil(8_000) { ime.get().settled }
        return ime.get()
    }

    /** Проверяет границы элемента относительно верхней границы клавиатуры перед физическим тапом. */
    private fun assertAboveKeyboard(tag: String, ime: ImeFrame) {
        val node = compose.onNodeWithTag(tag).assertIsDisplayed().fetchSemanticsNode()
        val bounds = node.boundsInWindow
        val height = compose.runOnIdle { compose.activity.windowManager.currentWindowMetrics.bounds.height() }
        val keyboardTop = height - ime.currentBottom
        assertTrue("$tag must fit completely above the IME: $bounds, IME top=$keyboardTop",
            bounds.width > 0 && bounds.height + 1 >= node.size.height && bounds.bottom <= keyboardTop + 1)
    }

    @Suppress("DEPRECATION") // Как в манифесте MainActivity: Compose получает отступы IME в edge-to-edge.
    private fun configureEdgeToEdgeWindow() = compose.runOnIdle {
        WindowCompat.setDecorFitsSystemWindows(compose.activity.window, false)
        compose.activity.window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
    }

    private fun withSoftKeyboard(test: () -> Unit) {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        fun shell(command: String): String =
            ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand(command))
                .bufferedReader().use { it.readText().trim() }

        val setting = "show_ime_with_hard_keyboard"
        val previous = shell("settings get secure $setting")
        try {
            shell("settings put secure $setting 1")
            test()
        } finally {
            if (previous == "0" || previous == "1") shell("settings put secure $setting $previous")
            else shell("settings delete secure $setting")
        }
    }

    @Test
    @OptIn(ExperimentalLayoutApi::class)
    fun otpAndProjectEmitTheirOwnValues() = withSoftKeyboard {
        configureEdgeToEdgeWindow()
        var code by mutableStateOf<String?>(null)
        var otpError by mutableStateOf<Int?>(null)
        var project: String? = null
        val ime = AtomicReference(ImeFrame(0, 0))
        compose.setContent {
            val density = LocalDensity.current
            val current = WindowInsets.ime.getBottom(density)
            val target = WindowInsets.imeAnimationTarget.getBottom(density)
            SideEffect { ime.set(ImeFrame(current, target)) }
            if (code == null) {
                WorkspaceOtpScreen(
                    busy = false,
                    error = otpError,
                    onSubmit = {
                        if (it == "123456") code = it else otpError = R.string.auth_invalid_otp
                    },
                    onBack = {},
                )
            } else {
                WorkspaceProjectsScreen(
                    projects = listOf(AuthProject("research-86955495", "Исследования"), AuthProject("support-86955496", "👩‍🔬 Поддержка")),
                    busy = false,
                    error = null,
                    onSelect = { project = it },
                    onBack = {},
                )
            }
        }

        val input = compose.onNodeWithTag("authOtp")
        val submit = compose.onNodeWithTag("authOtpSubmit").assertIsNotEnabled()
        captureAuthScreen("auth-otp-empty")
        input.assertIsDisplayed().performTouchInput { click() }
        input.assertIsFocused()
        awaitSettledIme(ime)
        input.performTextInput("1")
        submit.assertIsNotEnabled()
        assertOtpInk(activeCell = 1)
        captureAuthScreen("auth-otp-partial-ime")

        input.performTextInput("28a456-")
        assertAboveKeyboard("authOtpSubmit", awaitSettledIme(ime))
        assertOtpInk(activeCell = null)
        captureAuthScreen("auth-otp-complete-ime")
        submit.assertIsEnabled().performTouchInput { click() }
        compose.onNodeWithTag("authStatus").assertIsDisplayed()
        captureAuthScreen("auth-otp-invalid")

        input.performTouchInput { click(Offset(width * 5f / 12f, height / 2f)) }
        input.assertIsFocused()
        awaitSettledIme(ime)
        assertOtpInk(activeCell = 2)
        captureAuthScreen("auth-otp-edit-middle-ime")
        input.performTextInput("3")
        submit.performScrollTo().assertIsEnabled().performClick()
        compose.runOnIdle { assertEquals("123456", code) }

        assertPaintedWhite(compose.onNodeWithText("Исследования", useUnmergedTree = true))
        assertPaintedWhite(compose.onNodeWithText("👩‍🔬 Поддержка", useUnmergedTree = true))
        captureAuthScreen("auth-projects")
        compose.onNodeWithTag("authProject-support-86955496").performClick()
        compose.runOnIdle { assertEquals("support-86955496", project) }
    }

    /** Проверяет цвет введённых цифр и рамку именно в активной ячейке. */
    private fun assertOtpInk(activeCell: Int?) {
        val input = compose.onNodeWithTag("authOtp")
        val pixels = input.captureToImage().toPixelMap()
        assertPaintedWhite(input)
        val accent = Color(0xFFFF8438)
        repeat(6) { cell ->
            val centerX = (2 * cell + 1) * pixels.width / 12
            val hasOutline = (0 until 8).any { row -> pixels[centerX, row] == accent }
            assertEquals("Accent outline of OTP cell ${cell + 1}", cell == activeCell, hasOutline)
        }
    }

    /** Проверяет пиксели текста, поскольку узел Compose доступен даже при чёрном цвете. */
    private fun assertPaintedWhite(node: SemanticsNodeInteraction) {
        val pixels = node.captureToImage().toPixelMap()
        val whiteCount = (0 until pixels.height).sumOf { y ->
            (0 until pixels.width).count { x -> pixels[x, y] == Color.White }
        }
        assertTrue("The text must render with a white foreground", whiteCount > 10)
    }

    /** Сохраняет весь экран, включая нативный IME, только в инструментальном прогоне со съёмкой. */
    private fun captureAuthScreen(name: String) {
        if (InstrumentationRegistry.getArguments().getString("captureWorkspaceAuth") != "true") return
        compose.waitForIdle()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val directory = requireNotNull(instrumentation.targetContext.getExternalFilesDir(null))
        val bitmap = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
        try {
            File(directory, "$name.png").outputStream().use { output ->
                check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, output))
            }
        } finally {
            bitmap.recycle()
        }
    }

    @Test
    fun switchesOneAccountAndSignsOutAnotherByIdentifier() {
        var selected: Pair<String, ULong>? = null
        var signedOut: Pair<String, ULong>? = null
        compose.setContent {
            MaterialTheme {
                WorkspaceAccountSettings(
                    accounts = listOf(
                        WorkspaceAccountRow("a", 1uL, "Person A", "https://a.example", true, R.string.auth_account_current, null),
                        WorkspaceAccountRow("b", 2uL, "Person B", "https://b.example", false, R.string.auth_account_active, R.string.auth_account_select),
                    ),
                    busy = false,
                    error = null,
                    onAccountClicked = { id, generation -> selected = id to generation },
                    onAdd = {},
                    onLogout = { id, generation -> signedOut = id to generation },
                )
            }
        }

        compose.onNodeWithTag("authAccount-b").performClick()
        compose.onNodeWithTag("authLogout").performClick()
        compose.runOnIdle {
            assertEquals("b" to 2uL, selected)
            assertEquals("a" to 1uL, signedOut)
        }
    }

    @Test
    fun presenceRefreshPreservesDraftAndUpdatesOnlyTheChangedBaseline() {
        val profile = Any()
        val owner = Any()
        var details by mutableStateOf(OwnProfileDetails("Demo", null, "Confirmed", "🟦", OwnProfilePresence.ACTIVE))
        lateinit var text: WorkspaceStatusField
        lateinit var emoji: WorkspaceStatusField
        compose.setContent {
            text = rememberWorkspaceStatusField(profile, owner, 1uL, details.statusText)
            emoji = rememberWorkspaceStatusField(profile, owner, 1uL, details.statusEmoji)
        }

        compose.runOnIdle {
            text.value = "Unsaved"
            emoji.value = "🟩"
            details = details.copy(presence = OwnProfilePresence.IDLE)
        }
        compose.runOnIdle {
            assertEquals("Unsaved", text.value)
            assertEquals("🟩", emoji.value)
            details = details.copy(statusText = "Updated on server")
        }
        compose.runOnIdle {
            assertEquals("Unsaved", text.value)
            assertEquals(true, text.changed)
            text.value = "Updated on server"
            assertEquals(false, text.changed)
            assertEquals("🟩", emoji.value)
        }
    }
}
