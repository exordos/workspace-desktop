package com.exordos.workspace.android

import android.graphics.Bitmap
import android.os.ParcelFileDescriptor
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.core.view.WindowCompat
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.ime
import androidx.compose.material3.Text
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.click
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.calendar.CalendarAgendaSlot
import com.exordos.workspace.android.calendar.CalendarAgendaState
import com.exordos.workspace.android.calendar.CalendarEventDetails
import com.exordos.workspace.android.calendar.CalendarEventReference
import com.exordos.workspace.android.calendar.CalendarEventRow
import com.exordos.workspace.android.calendar.CalendarEditorFields
import com.exordos.workspace.android.calendar.CalendarEditorOption
import com.exordos.workspace.android.calendar.WorkspaceCalendarAgenda
import com.exordos.workspace.android.calendar.WorkspaceCalendarEditor
import com.exordos.workspace.android.calendar.WorkspaceCalendarEvent
import com.exordos.workspace.android.chat.ChatCatalogFolder
import com.exordos.workspace.android.chat.ChatCatalogRow
import com.exordos.workspace.android.chat.ChatCatalogScreen
import com.exordos.workspace.android.chat.ChatCatalogState
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatCatalogTarget
import com.exordos.workspace.android.chat.ChatChannelState
import com.exordos.workspace.android.chat.ChatConversationScreen
import com.exordos.workspace.android.chat.ChatConversationState
import com.exordos.workspace.android.chat.ChatHistoryRow
import com.exordos.workspace.android.chat.ChatMessageDelivery
import com.exordos.workspace.android.chat.ChatTopicRow
import com.exordos.workspace.android.mail.MailFolder
import com.exordos.workspace.android.mail.MailComposeText
import com.exordos.workspace.android.mail.MailInboxState
import com.exordos.workspace.android.mail.MailMessageContent
import com.exordos.workspace.android.mail.MailMessageGroup
import com.exordos.workspace.android.mail.MailMessageRow
import com.exordos.workspace.android.mail.MailRecipientInput
import com.exordos.workspace.android.mail.MailSenderOption
import com.exordos.workspace.android.mail.MailEditorRoute
import com.exordos.workspace.android.mail.opensReadOnly
import com.exordos.workspace.android.mail.ReadOnlySavedMailDraft
import com.exordos.workspace.android.mail.WorkspaceMailCompose
import com.exordos.workspace.android.mail.WorkspaceMailFolders
import com.exordos.workspace.android.mail.WorkspaceMailInbox
import com.exordos.workspace.android.mail.WorkspaceMailMessage
import com.exordos.workspace.android.shell.WorkspacePresentation
import com.exordos.workspace.android.shell.WorkspaceProfileIcon
import com.exordos.workspace.android.shell.WorkspaceSection
import com.exordos.workspace.android.shell.WorkspaceShell
import com.exordos.workspace.android.shell.WorkspaceShellState
import java.io.File
import java.time.LocalDateTime
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.workspace_android.MailComposeFields

@RunWith(AndroidJUnit4::class)
class WorkspaceSectionsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun savedDraftWithoutWritePermissionOrHandleOpensReader() {
        val editable = MailEditorRoute.Saved("mailbox-a", "draft-folder", "message-a", null, readOnly = false)
        val withAttachments = editable.copy(readOnly = true)
        org.junit.Assert.assertTrue(withAttachments.opensReadOnly(canSend = false, hasReference = false))
        org.junit.Assert.assertTrue(editable.opensReadOnly(canSend = false, hasReference = false))
        org.junit.Assert.assertTrue(editable.opensReadOnly(canSend = true, hasReference = false))
        org.junit.Assert.assertFalse(editable.opensReadOnly(canSend = true, hasReference = true))
    }

    @Test
    fun rendersCatalogAndNavigatesBetweenRealSectionComposables() {
        openFixture()
        compose.onNodeWithTag("workspaceTab-Chat").assertIsSelected()
        compose.onNodeWithTag("chatRow-direct:anna").assertIsDisplayed()
        capture("workspace-chat-catalog")
        compose.onNodeWithTag("chatFolder-product").performClick().assertIsSelected()
        compose.onNodeWithTag("chatRow-direct:anna").assertDoesNotExist()
        capture("and-chat-folders")
        compose.onNodeWithTag("chatRow-channel:17").performClick()
        compose.onNodeWithTag("chatTopicDrawer").assertIsDisplayed()
        capture("workspace-chat-topics")
        compose.onNodeWithTag("chatTopic-Мобильная версия").performClick()
        compose.onNodeWithTag("chatConversation").assertIsDisplayed()
        capture("workspace-chat-conversation")
        compose.onNodeWithTag("chatComposer").performTextInput("Compose smoke")
        compose.onNodeWithTag("chatSend").performClick()
        compose.onNodeWithText("Compose smoke").assertIsDisplayed()
        compose.onNodeWithTag("chatBack").performClick()
        compose.onNodeWithTag("chatTopicDrawer").assertIsDisplayed()
        compose.onNodeWithTag("chatBack").performClick()

        compose.onNodeWithTag("workspaceTab-Mail").performClick().assertIsSelected()
        compose.onNodeWithTag("mailRow-m1").assertIsDisplayed()
        capture("workspace-mail-inbox")
        compose.onNodeWithTag("mailUnread").performClick().assertIsSelected()
        compose.onNodeWithTag("mailRow-m2").assertDoesNotExist()
        compose.onNodeWithTag("mailRow-m1").performClick()
        compose.onNodeWithTag("workspaceMailMessage").assertIsDisplayed()
        capture("workspace-mail-message")

        compose.onNodeWithTag("workspaceTab-Calendar").performClick().assertIsSelected()
        compose.onNodeWithTag("calendarEvent-e1").assertIsDisplayed()
        capture("workspace-calendar-day")
        compose.onNodeWithTag("calendarNext").performClick()
        compose.onNodeWithText("15 октября 2026").assertIsDisplayed()
        compose.onNodeWithTag("calendarEvent-e1").performClick()
        compose.onNodeWithTag("workspaceCalendarEvent").assertIsDisplayed()
        capture("workspace-calendar-event")
    }

    @Test
    fun displaysSearchEmptyStateAndSendsQueryToCatalogOwner() {
        openFixture()
        compose.onNodeWithTag("chatCatalogSearch").performTextInput("unlisted")
        compose.onNodeWithTag("chatCatalogEmpty").assertIsDisplayed()
        compose.onNodeWithTag("chatRow-direct:anna").assertDoesNotExist()
    }

    @Test
    fun keepsShortHistoryByTheComposerAndAnchorsItWhenOlderRowsLoad() {
        var olderLoaded by mutableStateOf(false)
        val latest = ChatHistoryRow.Message("latest", null, "Latest message", null, true)
        compose.setContent {
            WorkspaceShell(
                WorkspaceShellState(
                    WorkspacePresentation("fixture-history", 1UL, 1),
                    WorkspaceSection.Chat,
                    setOf(WorkspaceSection.Chat),
                    showBottomBar = false,
                ),
                onSectionSelected = {},
            ) {
                val history = if (olderLoaded) {
                    listOf(latest) + List(25) { index ->
                        ChatHistoryRow.Message("older-$index", null, "Older message $index", null, false)
                    }
                } else listOf(latest)
                ChatConversationScreen(
                    state = ChatConversationState("Team", null, ChatCatalogStatus.Ready, history, "", true),
                    onBack = {},
                    onDraftChanged = {},
                    onSend = {},
                    onRetry = {},
                    onLoadEarlier = if (olderLoaded) null else { { olderLoaded = true } },
                )
            }
        }
        val newest = compose.onNodeWithTag("chatMessage-latest").assertIsDisplayed()
        val initialBottom = newest.getUnclippedBoundsInRoot().bottom
        val composerTop = compose.onNodeWithTag("chatComposer").getUnclippedBoundsInRoot().top
        assertTrue("The short history should end by the composer", composerTop - initialBottom in 0.dp..40.dp)

        compose.onNodeWithTag("chatLoadEarlier").performClick()
        newest.assertIsDisplayed()
        assertEquals(initialBottom, newest.getUnclippedBoundsInRoot().bottom)
    }

    @Test
    fun sendsEditedMailAndCalendarFieldsToTheirOwners() = withSoftKeyboard {
        compose.runOnIdle {
            WindowCompat.setDecorFitsSystemWindows(compose.activity.window, false)
            compose.activity.window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }
        val imeVisible = java.util.concurrent.atomic.AtomicBoolean()
        var mail by mutableStateOf(MailComposeText())
        var calendar by mutableStateOf(
            CalendarEditorFields("", "calendar", LocalDateTime.of(2026, 10, 14, 12, 0), LocalDateTime.of(2026, 10, 14, 13, 0)),
        )
        var sentMail: MailComposeText? = null
        var savedEvent: CalendarEditorFields? = null
        var editingCalendar by mutableStateOf(false)
        compose.setContent {
            val keyboardInset = WindowInsets.ime.getBottom(LocalDensity.current)
            SideEffect { imeVisible.set(keyboardInset > 0) }
            val section = if (editingCalendar) WorkspaceSection.Calendar else WorkspaceSection.Mail
            WorkspaceShell(
                WorkspaceShellState(WorkspacePresentation("fixture-write", 1UL, 1), section, setOf(section)),
                onSectionSelected = {},
            ) {
                if (editingCalendar) {
                    WorkspaceCalendarEditor(
                        value = calendar,
                        calendars = listOf(CalendarEditorOption("calendar", "Работа")),
                        editing = false,
                        busy = false,
                        problem = null,
                        retry = false,
                        onValueChange = { calendar = it },
                        onSave = { savedEvent = calendar },
                        onBack = {},
                    )
                } else {
                    WorkspaceMailCompose(
                        value = mail,
                        senders = listOf(MailSenderOption("sender", "anna@example.com")),
                        selectedSenderId = "sender",
                        canChangeSender = false,
                        busy = false,
                        error = null,
                        onValueChange = { mail = it },
                        onSender = {},
                        onSave = {},
                        onSend = { sentMail = mail },
                        onBack = {},
                    )
                }
            }
        }
        compose.onNodeWithTag("mailComposeTo").performClick().performTextInput("team@example.com")
        compose.waitUntil(5_000) { imeVisible.get() }
        compose.onNodeWithTag("mailComposeSubject").performTextInput("Review")
        compose.onNodeWithTag("mailComposeBody").performTextInput("Ready")
        compose.onNodeWithTag("mailComposeSend").assertIsDisplayed().assertIsEnabled().performTouchInput { click() }
        compose.runOnIdle {
            assertEquals(MailComposeText(to = MailRecipientInput(input = "team@example.com"), subject = "Review", body = "Ready"), sentMail)
            editingCalendar = true
        }
        compose.onNodeWithTag("calendarEditorTitle").performTextInput("Team sync")
        compose.onNodeWithTag("calendarEditorSave").assertIsDisplayed().assertIsEnabled().performTouchInput { click() }
        compose.runOnIdle { assertEquals("Team sync", savedEvent?.title) }
    }

    /** На эмуляторе показывает IME даже при подключённой клавиатуре и восстанавливает настройку. */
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
            when (previous) {
                "0", "1" -> shell("settings put secure $setting $previous")
                else -> shell("settings delete secure $setting")
            }
        }
    }

    @Test
    fun backAsksToSaveADraftAndUnconfirmedSendOnlyOffersVerification() {
        var checking by mutableStateOf(false)
        var busy by mutableStateOf(false)
        var saves = 0
        var checks = 0
        var closes = 0
        compose.setContent {
            WorkspaceShell(
                WorkspaceShellState(WorkspacePresentation("fixture-mail-back", 1UL, 1), WorkspaceSection.Mail,
                    setOf(WorkspaceSection.Mail)),
                onSectionSelected = {},
            ) {
                WorkspaceMailCompose(
                    value = MailComposeText(to = MailRecipientInput(listOf("team@example.com")), body = "Unsent"),
                    senders = emptyList(),
                    selectedSenderId = null,
                    canChangeSender = false,
                    busy = busy,
                    error = null,
                    onValueChange = {},
                    onSender = {},
                    onSave = if (checking) null else { { saves++ } },
                    onSend = {
                        checks++
                        busy = true
                    },
                    onBack = { closes++ },
                    locked = checking,
                    checkingSend = checking,
                    confirmLeave = !checking,
                    uncertainExit = checking,
                )
            }
        }
        compose.onNodeWithTag("mailComposeBack").performClick()
        compose.onNodeWithTag("workspaceLeaveContinue").performClick()
        compose.runOnIdle { assertEquals(0, closes) }
        compose.onNodeWithTag("mailComposeBack").performClick()
        compose.onNodeWithTag("workspaceLeaveSave").performClick()
        compose.runOnIdle {
            assertEquals(1, saves)
            assertEquals(0, closes)
            checking = true
        }
        compose.onNodeWithTag("mailComposeBody").assertIsNotEnabled()
        compose.onNodeWithTag("mailComposeSave").assertDoesNotExist()
        compose.onNodeWithTag("mailComposeSend").performClick().assertIsNotEnabled()
        compose.runOnIdle {
            assertEquals(1, checks)
            assertEquals(1, saves)
        }
    }

    @Test
    fun opensDraftContentWithoutShowingWriteActions() {
        compose.setContent {
            WorkspaceShell(
                WorkspaceShellState(
                    WorkspacePresentation("fixture-read-only-draft", 1UL, 1),
                    WorkspaceSection.Mail,
                    setOf(WorkspaceSection.Mail),
                ),
                onSectionSelected = {},
            ) {
                ReadOnlySavedMailDraft(
                    MailComposeFields(listOf("team@example.com"), emptyList(), emptyList(), "Draft review", "Saved body", null),
                    "sender@example.com",
                    onBack = {},
                    attachmentCount = 2uL,
                )
            }
        }
        compose.onNodeWithText("Draft review").assertIsDisplayed()
        compose.onNodeWithText("Saved body").assertIsDisplayed()
        compose.onNodeWithTag("mailComposeSave").assertDoesNotExist()
        compose.onNodeWithTag("mailComposeSend").assertDoesNotExist()
    }

    private fun openFixture() {
        compose.setContent { FixtureContent() }
        compose.waitForIdle()
    }

    private fun capture(name: String) {
        if (InstrumentationRegistry.getArguments().getString("captureWorkspaceSections") != "true") return
        compose.waitForIdle()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val directory = requireNotNull(instrumentation.targetContext.getExternalFilesDir(null))
        val image = compose.onNodeWithTag("workspaceShell").captureToImage().asAndroidBitmap()
        try {
            File(directory, "$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        } finally {
            image.recycle()
        }
    }
}

@androidx.compose.runtime.Composable
private fun FixtureContent() {
    var section by remember { mutableStateOf(WorkspaceSection.Chat) }
    var chatFolder by remember { mutableStateOf<String?>(null) }
    var chatQuery by remember { mutableStateOf("") }
    var topicQuery by remember { mutableStateOf("") }
    var openedChat by remember { mutableStateOf<ChatCatalogTarget?>(null) }
    var enteredFromChannel by remember { mutableStateOf(false) }
    var draft by remember { mutableStateOf("") }
    var sent by remember { mutableStateOf(emptyList<ChatHistoryRow.Message>()) }
    var mailUnreadOnly by remember { mutableStateOf(false) }
    var mailQuery by remember { mutableStateOf("") }
    var foldersOpen by remember { mutableStateOf(false) }
    var mailSelection by remember { mutableStateOf(emptySet<String>()) }
    var openedMessage by remember { mutableStateOf<String?>(null) }
    var day by remember { mutableStateOf(14) }
    var openedEvent by remember { mutableStateOf<CalendarEventReference?>(null) }
    WorkspaceShell(
        state = WorkspaceShellState(
            WorkspacePresentation("fixture", 1UL, 1),
            section,
            WorkspaceSection.entries.toSet(),
            WorkspaceProfileIcon(initials = "АМ"),
            showBottomBar = section != WorkspaceSection.Chat ||
                (openedChat !is ChatCatalogTarget.Topic && openedChat !is ChatCatalogTarget.Direct),
        ),
        onSectionSelected = { section = it },
    ) { selected ->
        when (selected) {
            WorkspaceSection.Chat -> when (val target = openedChat) {
                is ChatCatalogTarget.Topic, is ChatCatalogTarget.Direct -> ChatConversationScreen(
                    state = ChatConversationState(
                        title = if (target is ChatCatalogTarget.Topic) "Команда продукта" else "Анна Волкова",
                        subtitle = (target as? ChatCatalogTarget.Topic)?.let { topic ->
                            fixtureTopics.firstOrNull { it.id == topic.topicId }?.topic
                        },
                        status = ChatCatalogStatus.Ready,
                        newestFirst = sent + fixtureHistory,
                        draft = draft,
                        canSend = true,
                    ),
                    onBack = {
                        openedChat = if (target is ChatCatalogTarget.Topic && enteredFromChannel) {
                            ChatCatalogTarget.Channel(target.channelId)
                        } else null
                    },
                    onDraftChanged = { draft = it },
                    onSend = {
                        sent = listOf(
                            ChatHistoryRow.Message("sent-${sent.size}", null, draft, "11:20", true, ChatMessageDelivery.Confirmed),
                        ) + sent
                        draft = ""
                    },
                    onRetry = {},
                )
                is ChatCatalogTarget.Channel, null -> {
                    val channel = target
                    ChatCatalogScreen(
                        state = ChatCatalogState(
                            query = chatQuery,
                            folders = listOf(ChatCatalogFolder(null, "Все чаты", 6), ChatCatalogFolder("product", "Команда", 3)),
                            selectedFolderId = chatFolder,
                            status = ChatCatalogStatus.Ready,
                            rows = fixtureChats.filter {
                                (chatFolder == null || it.target !is ChatCatalogTarget.Direct) &&
                                    it.title.contains(chatQuery, ignoreCase = true)
                            },
                        ),
                        onQueryChanged = { chatQuery = it },
                        onFolderSelected = {
                            openedChat = null
                            chatFolder = it
                        },
                        onOpen = {
                            enteredFromChannel = false
                            openedChat = it
                        },
                        onCreate = {},
                        onRetry = {},
                        topics = channel?.let {
                            ChatChannelState(
                                title = "Команда продукта",
                                summary = "5 участников",
                                channelId = it.channelId,
                                query = topicQuery,
                                status = ChatCatalogStatus.Ready,
                                topics = fixtureTopics.filter { topic -> topic.topic.contains(topicQuery, ignoreCase = true) },
                            )
                        },
                        onTopicQueryChanged = { topicQuery = it },
                        onDismissTopics = { openedChat = null },
                        onOpenTopic = {
                            enteredFromChannel = true
                            openedChat = it
                        },
                    )
                }
            }
            WorkspaceSection.Mail -> when {
                openedMessage != null -> WorkspaceMailMessage(
                    MailMessageContent(
                        "Дизайн-ревью Workspace",
                        "Анна Волкова",
                        "10:24",
                        "Подготовила повестку встречи.\n\nПосмотрим календарь и почту, обсудим сценарии на мобильном.",
                        senderAddress = "anna@example.com",
                        recipient = "Марк Соколов",
                    ),
                    onBack = { openedMessage = null },
                    onReply = {},
                    onReplyAll = {},
                    onForward = {},
                )
                foldersOpen -> WorkspaceMailFolders(
                    listOf(MailFolder("inbox", "main", "Входящие"), MailFolder("inbox", "sent", "Отправленные")),
                    onFolder = { foldersOpen = false },
                    onBack = { foldersOpen = false },
                )
                else -> WorkspaceMailInbox(
                    state = MailInboxState.Ready(
                        fixtureMail.map { group ->
                            group.copy(messages = group.messages.filter {
                                (!mailUnreadOnly || it.unread) && it.subject.contains(mailQuery, ignoreCase = true)
                            })
                        },
                    ),
                    query = mailQuery,
                    unreadOnly = mailUnreadOnly,
                    selectedMessageIds = mailSelection,
                    onQueryChanged = { mailQuery = it },
                    onUnreadOnlyChanged = { mailUnreadOnly = it },
                    onOpenFolders = { foldersOpen = true },
                    onCompose = {},
                    onOpenMessage = { openedMessage = it },
                    onToggleSelected = { id ->
                        mailSelection = if (id in mailSelection) mailSelection - id else mailSelection + id
                    },
                    onRetry = {},
                )
            }
            WorkspaceSection.Calendar -> if (openedEvent == null) {
                WorkspaceCalendarAgenda(
                    dateLabel = "$day октября 2026",
                    state = CalendarAgendaState.Ready(fixtureSlots),
                    onPrevious = { day-- },
                    onNext = { day++ },
                    onSelectDate = null,
                    onOpenEvent = { openedEvent = it },
                    onCreate = {},
                    onRetry = {},
                )
            } else {
                WorkspaceCalendarEvent(
                    CalendarEventDetails(
                        "Синхронизация команды", "$day октября, 12:00–13:00", "Работа", "Онлайн",
                        null, organizer = "Анна Волкова", participants = listOf("Марк Соколов", "Павел Орлов"),
                    ),
                    onBack = { openedEvent = null },
                    onEdit = {},
                )
            }
            WorkspaceSection.Profile, WorkspaceSection.Services -> Text(section.name)
        }
    }
}

private val fixtureChats = listOf(
    ChatCatalogRow(
        ChatCatalogTarget.Channel("17"), "Команда продукта", initials = "КП",
        preview = "2 обсуждения", lastActivity = "10:13", unreadCount = 3,
    ),
    ChatCatalogRow(
        ChatCatalogTarget.Direct("anna"), "Анна Волкова", initials = "АВ",
        preview = "Сборка готова к проверке", lastActivity = "10:13", hasMention = true, pinned = true,
    ),
    ChatCatalogRow(
        ChatCatalogTarget.Topic("17", "mobile"), "Команда продукта # Мобильная версия",
        initials = "КП", preview = "Встречаемся в 14:30", previewAuthor = "Анна Волкова",
        lastActivity = "Пн", unreadCount = 3, pinned = true,
    ),
    ChatCatalogRow(
        ChatCatalogTarget.Direct("mark"), "Марк Соколов", initials = "МС",
        preview = "Сценарии проверены", lastActivity = "Вчера", unreadCount = 3,
    ),
)

private val fixtureTopics = listOf(
    ChatTopicRow("mobile", "Мобильная версия", "Встречаемся в 14:30", "Анна Волкова", 3, color = Color(0xFFFF8438)),
    ChatTopicRow("release", "Выпуск", "Сборка готова", "Марк Соколов", color = Color(0xFF427BDC)),
)

private val fixtureHistory = listOf(
    ChatHistoryRow.Message("m2", null, "Спасибо! Посмотрю после обеда.", "10:47", true, ChatMessageDelivery.Confirmed),
    ChatHistoryRow.Message("m1", "Анна Волкова", "Сборка готова к проверке. Встречаемся в 14:30.", "10:43", false),
    ChatHistoryRow.DateDivider("oct14", "14 октября"),
)

private val fixtureMail = listOf(
    MailMessageGroup("today", "Сегодня", listOf(
        MailMessageRow("m1", "Анна Волкова", "Дизайн-ревью Workspace", "Подготовила повестку встречи", "10:24", unread = true, starred = true),
        MailMessageRow("m2", "Марк Соколов", "Протокол встречи", "Обновление по итогам обсуждения", "9:18", unread = false),
    )),
)

private val fixtureSlots = listOf(
    CalendarAgendaSlot("9", "09:00", emptyList()),
    CalendarAgendaSlot("10", "10:00", emptyList()),
    CalendarAgendaSlot("11", "11:00", emptyList()),
    CalendarAgendaSlot("12", "12:00", listOf(
        CalendarEventRow(CalendarEventReference("work", "e1"), "Синхронизация команды", "12:00–13:00", Color(0xFF6950A7)),
    )),
    CalendarAgendaSlot("13", "13:00", listOf(
        CalendarEventRow(CalendarEventReference("work", "e2"), "Дизайн-ревью", "13:00–14:00", Color(0xFF326DCC)),
    )),
    CalendarAgendaSlot("14", "14:00", emptyList()),
)
