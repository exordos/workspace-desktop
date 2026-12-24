package com.exordos.workspace.android

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.widthIn
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.DpRect
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.espresso.Espresso.pressBack
import androidx.test.platform.app.InstrumentationRegistry
import com.exordos.workspace.android.chat.ChatCatalogFolder
import com.exordos.workspace.android.chat.ChatCatalogRow
import com.exordos.workspace.android.chat.ChatCatalogScreen
import com.exordos.workspace.android.chat.ChatCatalogState
import com.exordos.workspace.android.chat.ChatCatalogStatus
import com.exordos.workspace.android.chat.ChatCatalogTarget
import com.exordos.workspace.android.chat.ChatChannelState
import com.exordos.workspace.android.chat.ChatTopicRow
import com.exordos.workspace.android.shell.WorkspacePresentation
import com.exordos.workspace.android.shell.WorkspaceSection
import com.exordos.workspace.android.shell.WorkspaceShell
import com.exordos.workspace.android.shell.WorkspaceShellState
import java.io.File
import kotlin.math.roundToInt
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

@OptIn(ExperimentalTestApi::class)
class WorkspaceTopicDrawerTest {
    private val motion = TopicDrawerMotionScale()
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>(effectContext = motion)

    @Test
    fun channelHeadingDoesNotShiftCatalogAtRegularWidth() = assertChannelHeadingKeepsCatalog(390.dp, 1f)

    @Test
    fun channelHeadingDoesNotShiftNarrowCatalogWithLargerFont() = assertChannelHeadingKeepsCatalog(320.dp, 2f)

    private fun assertChannelHeadingKeepsCatalog(width: Dp, fontScale: Float) {
        val title = "Команда продукта и мобильной разработки Workspace"
        val summary = "5 участников, 2 в сети"
        showCatalog(headerTitle = title, headerSummary = summary, fixtureWidth = width, fontScale = fontScale)
        val scenario = "width=${catalog().getUnclippedBoundsInRoot().width.value}dp fontScale=$fontScale"
        fun positions(phase: String, topicOpen: Boolean): CatalogPositions = catalogPositions(topicOpen).also {
            Log.i("WorkspaceTopicDrawerLayout", "$scenario phase=$phase px=$it")
        }
        val baseline = positions("baseline", topicOpen = false)

        openChannel()
        val titleBounds = compose.onNodeWithText(title).assertIsDisplayed().fetchSemanticsNode().boundsInRoot
        val summaryBounds = compose.onNodeWithText(summary).assertIsDisplayed().fetchSemanticsNode().boundsInRoot
        val headerBounds = compose.onNodeWithTag("chatCatalogHeader").fetchSemanticsNode().boundsInRoot
        assertTrue("Both lines fit in the fixed header", titleBounds.top >= headerBounds.top &&
            titleBounds.bottom <= summaryBounds.top && summaryBounds.bottom <= headerBounds.bottom)
        assertEquals("Open with both header lines", baseline, positions("open", topicOpen = true))

        val expandedLeft = drawer().getUnclippedBoundsInRoot().left
        startDrag()
        moveDrawerBy(0.20f)
        assertTrue(drawer().getUnclippedBoundsInRoot().left > expandedLeft)
        assertEquals("Before finger lifts", baseline, positions("drag", topicOpen = true))
        finishDrag()
        drawer().assertIsDisplayed()
        assertEquals("After the drawer springs back", baseline, positions("spring-back", topicOpen = true))

        startDrag()
        moveDrawerBy(0.52f)
        assertEquals("During the dismissing gesture", baseline, positions("drag-to-close", topicOpen = true))
        finishDrag()
        drawer().assertDoesNotExist()
        assertEquals("After closing", baseline, positions("closed", topicOpen = false))
    }

    @Test
    fun drawerFollowsTheFingerBeforeUpAndShortDragSettlesOpen() {
        val fixture = showCatalog()
        openChannel()
        val initial = drawer().getUnclippedBoundsInRoot()
        val full = catalog().getUnclippedBoundsInRoot()
        val rail = minOf(74.dp, full.width / 4)
        assertEquals(rail.value, (initial.left - full.left).value, 1f)
        assertEquals((full.width - rail).value, initial.width.value, 1f)

        startDrag()
        moveDrawerBy(0.20f)
        val partial = drawer().getUnclippedBoundsInRoot()
        assertTrue("Drawer must move before the finger is released", partial.left > initial.left + 24.dp)
        assertTrue("Short drag must stay before the midpoint", partial.left < initial.left + initial.width / 2)
        finishDrag()

        assertEquals(initial.left.value, drawer().getUnclippedBoundsInRoot().left.value, 1f)
        compose.runOnIdle { assertEquals(0, fixture.dismissals) }
    }

    @Test
    fun reversedAndCancelledDragsStayOpenEvenAfterPassingTheMidpoint() {
        val fixture = showCatalog()
        openChannel()
        val initial = drawer().getUnclippedBoundsInRoot()

        startDrag()
        moveDrawerBy(0.51f)
        assertTrue(drawer().getUnclippedBoundsInRoot().left > initial.left + initial.width / 2)
        moveDrawerBy(-0.45f)
        finishDrag()
        assertEquals(initial.left.value, drawer().getUnclippedBoundsInRoot().left.value, 1f)

        startDrag()
        moveDrawerBy(0.51f)
        assertTrue(drawer().getUnclippedBoundsInRoot().left > initial.left + initial.width / 2)
        catalog().performTouchInput { cancel() }
        assertEquals(initial.left.value, drawer().getUnclippedBoundsInRoot().left.value, 1f)
        compose.runOnIdle { assertEquals(0, fixture.dismissals) }
    }

    @Test
    fun releasingBeyondTheMidpointDismissesAndTheChannelCanReopen() {
        val capturing = captureEnabled()
        val fixture = if (capturing) showCatalog(demoCatalog(), demo = true) else showCatalog()
        if (capturing) {
            catalog().assertIsDisplayed()
            Log.i("WorkspaceTopicDrawerDemo", "capture-ready")
            pauseForCapture(3_000L)
        }
        openChannel()
        pauseForCapture()
        if (capturing) expandTopics()
        captureFrame("and-topic-drawer-open")
        val initial = drawer().getUnclippedBoundsInRoot()
        if (captureEnabled()) {
            startDrag()
            repeat(4) { moveDrawerBy(0.05f); pauseForCapture(75L) }
            captureFrame("and-topic-drawer-drag")
            pauseForCapture()
            finishDrag()
            assertEquals(initial.left.value, drawer().getUnclippedBoundsInRoot().left.value, 1f)
            pauseForCapture()
        }
        startDrag()
        if (captureEnabled()) {
            repeat(8) { moveDrawerBy(0.065f); pauseForCapture(75L) }
        } else {
            moveDrawerBy(0.52f)
        }
        assertTrue(drawer().getUnclippedBoundsInRoot().left > initial.left + initial.width / 2)
        pauseForCapture()
        finishDrag()
        drawer().assertDoesNotExist()
        compose.runOnIdle { assertEquals(1, fixture.dismissals) }
        pauseForCapture()
        openChannel()
        drawer().assertIsDisplayed()
        topic(0).assertIsDisplayed()
        pauseForCapture(7_000L)
    }

    @Test
    fun verticalGestureScrollsTopicsAndBackPreservesScrollAndExactSelection() {
        val fixture = showCatalog()
        openChannel()
        topic(3).assertDoesNotExist()
        expandTopics()
        topic(3).assertIsDisplayed()
        val position = drawer().getUnclippedBoundsInRoot().left
        topic(0).assertIsDisplayed()
        rows().performTouchInput { swipeUp(startY = height * 0.88f, endY = height * 0.16f) }
        topic(0).assertIsNotDisplayed()
        assertEquals(position.value, drawer().getUnclippedBoundsInRoot().left.value, 1f)
        rows().performScrollToIndex(14)
        val item = topic(14)
        val top = item.assertIsDisplayed().getUnclippedBoundsInRoot().top

        pressBack()
        drawer().assertDoesNotExist()
        openChannel()
        assertEquals(top.value, item.assertIsDisplayed().getUnclippedBoundsInRoot().top.value, 2f)
        item.performClick()
        compose.runOnIdle {
            assertEquals(1, fixture.dismissals)
            assertEquals(ChatCatalogTarget.Topic(ChannelId, "topic-14"), fixture.openedTopic)
        }
    }

    @Test
    fun shortcutChangesTheChannelAndReturnsToTheOriginalTopicList() {
        val fixture = showCatalog()
        openChannel()
        expandTopics()
        rows().performScrollToIndex(12)
        val top = topic(12).getUnclippedBoundsInRoot().top
        compose.onNodeWithTag("chatTopicChannel-$OtherChannelId").performClick()
        compose.onNodeWithTag("chatTopic-Новости").assertIsDisplayed()
        compose.runOnIdle { assertNull(fixture.openedTopic) }

        compose.onNodeWithTag("chatTopicChannel-$ChannelId").performClick()
        assertEquals(top.value, topic(12).assertIsDisplayed().getUnclippedBoundsInRoot().top.value, 2f)
    }

    @Test
    fun exposedAvatarsReuseTheScrolledCatalogAndOpenDirectChats() {
        val earlier = List(12) { index ->
            ChatCatalogRow(ChatCatalogTarget.Channel("earlier-$index"), "Канал $index", initials = "К$index")
        }
        val direct = ChatCatalogRow(ChatCatalogTarget.Direct("peer-anna"), "Анна Волкова", initials = "АВ")
        val fixture = showCatalog(chatCatalog.copy(rows = earlier + chatCatalog.rows + direct + earlier.map { row ->
            row.copy(target = ChatCatalogTarget.Channel("later-${row.title}"))
        }))
        compose.onNodeWithTag("chatCatalogRows").performScrollToIndex(10)
        val row = compose.onNodeWithTag("chatRow-channel:$ChannelId")
        val rowTop = row.assertIsDisplayed().getUnclippedBoundsInRoot().top
        openChannel()
        compose.onNodeWithTag("chatTopicChannel-$ChannelId").assertIsSelected()
        assertEquals(rowTop.value, row.getUnclippedBoundsInRoot().top.value, 2f)
        compose.onNodeWithTag("chatTopicDirect-peer-anna").assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals("peer-anna", fixture.openedDirect) }
    }

    @Test
    fun withReducedMotionTheDrawerReachesTheAnchorWithoutWaitingForASpring() {
        val fixture = showCatalog()
        motion.scaleFactor = 0f
        compose.mainClock.autoAdvance = false
        try {
            compose.runOnIdle { fixture.channel = ChannelId }
            compose.mainClock.advanceTimeBy(64L)
            val full = catalog().getUnclippedBoundsInRoot()
            val rail = minOf(74.dp, full.width / 4)
            val slide = drawer().getUnclippedBoundsInRoot()
            assertEquals(rail.value, (slide.left - full.left).value, 1f)

            compose.runOnIdle { fixture.channel = null }
            compose.mainClock.advanceTimeBy(64L)
            drawer().assertDoesNotExist()
        } finally {
            compose.mainClock.autoAdvance = true
        }
    }

    private fun showCatalog(
        catalogState: ChatCatalogState = chatCatalog,
        demo: Boolean = false,
        headerTitle: String? = null,
        headerSummary: String? = null,
        fixtureWidth: Dp? = null,
        fontScale: Float? = null,
    ): TopicDrawerFixture {
        val fixture = TopicDrawerFixture()
        compose.setContent {
            WorkspaceShell(
                WorkspaceShellState(WorkspacePresentation("topics-fixture", 1uL, 1), WorkspaceSection.Chat,
                    WorkspaceSection.entries.toSet()),
                onSectionSelected = {},
            ) {
                val density = LocalDensity.current
                val fixtureDensity = fontScale?.let { Density(density.density, it) } ?: density
                CompositionLocalProvider(LocalDensity provides fixtureDensity) {
                    ChatCatalogScreen(
                        catalogState.copy(query = fixture.query), { fixture.query = it }, {},
                        onOpen = { target ->
                            when (target) {
                                is ChatCatalogTarget.Channel -> fixture.channel = target.channelId
                                is ChatCatalogTarget.Direct -> {
                                    fixture.channel = null
                                    fixture.openedDirect = target.chatId
                                }
                                is ChatCatalogTarget.Topic -> fixture.openedTopic = target
                            }
                        },
                        onCreate = null,
                        onRetry = {},
                        modifier = fixtureWidth?.let { Modifier.widthIn(max = it) } ?: Modifier,
                        topics = fixture.channel?.let {
                            val state = channel(it, demo)
                            state.copy(query = fixture.topicQuery, title = headerTitle ?: state.title,
                                summary = headerSummary ?: state.summary)
                        },
                        onDismissTopics = { fixture.channel = null; fixture.dismissals++ },
                        onTopicQueryChanged = { fixture.topicQuery = it },
                        onOpenTopic = { fixture.openedTopic = it },
                    )
                }
            }
        }
        return fixture
    }

    private fun openChannel() = compose.onNodeWithTag("chatRow-channel:$ChannelId").performClick()
    private fun catalogPositions(topicOpen: Boolean): CatalogPositions {
        fun bounds(tag: String) = compose.onNodeWithTag(tag, useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        return CatalogPositions(
            headerHeight = bounds("chatCatalogHeader").height.roundToInt(),
            searchY = bounds(if (topicOpen) "chatTopicSearch" else "chatCatalogSearch").top.roundToInt(),
            foldersY = bounds("chatFolderStrip").top.roundToInt(),
            bodyY = bounds("chatCatalogBody").top.roundToInt(),
            firstChatY = bounds("chatRow-channel:$ChannelId").top.roundToInt(),
        )
    }
    private fun expandTopics() = compose.onNodeWithTag("chatTopicRange").performClick()
    private fun drawer() = compose.onNodeWithTag("chatTopicDrawer")
    private fun catalog() = compose.onNodeWithTag("chatCatalog")
    private fun rows() = compose.onNodeWithTag("chatTopicRows")
    private fun topic(index: Int): SemanticsNodeInteraction = compose.onNodeWithTag("chatTopic-${topicTitle(index)}")

    private fun startDrag() = catalog().performTouchInput { down(Offset(width * 0.34f, height * 0.53f)) }
    private fun moveDrawerBy(fraction: Float) = catalog().performTouchInput { moveBy(Offset(width * fraction, 0f)) }
    private fun finishDrag() = catalog().performTouchInput { up() }

    private fun captureEnabled() = InstrumentationRegistry.getArguments().getString("captureTopicDrawer") == "true"

    private fun pauseForCapture(millis: Long = 550L) {
        if (captureEnabled()) Thread.sleep(millis)
    }

    private fun captureFrame(name: String) {
        if (!captureEnabled()) return
        val directory = requireNotNull(InstrumentationRegistry.getInstrumentation().targetContext.getExternalFilesDir(null))
        val bitmap = compose.onNodeWithTag("workspaceShell").captureToImage().asAndroidBitmap()
        try {
            File(directory, "$name.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        } finally {
            bitmap.recycle()
        }
    }
}

private class TopicDrawerFixture {
    var channel by mutableStateOf<String?>(null)
    var query by mutableStateOf("")
    var topicQuery by mutableStateOf("")
    var openedTopic: ChatCatalogTarget.Topic? = null
    var openedDirect: String? = null
    var dismissals = 0
}

private data class CatalogPositions(
    val headerHeight: Int,
    val searchY: Int,
    val foldersY: Int,
    val bodyY: Int,
    val firstChatY: Int,
)

private class TopicDrawerMotionScale : MotionDurationScale {
    @Volatile override var scaleFactor = 1f
}

private val DpRect.width get() = right - left

private const val ChannelId = "product"
private const val OtherChannelId = "team"
private val channelRows = listOf(
    ChatCatalogRow(ChatCatalogTarget.Channel(ChannelId), "Команда продукта", initials = "КП",
        preview = "Обсуждение проекта", unreadCount = 12, avatarColor = Color(0xFF704E95)),
    ChatCatalogRow(ChatCatalogTarget.Channel(OtherChannelId), "Рабочий чат", initials = "РЧ",
        preview = "Обсуждение проекта", unreadCount = 3, avatarColor = Color(0xFF255B73)),
)
private val chatCatalog = ChatCatalogState("", listOf(ChatCatalogFolder(null, "Все чаты")), null,
    ChatCatalogStatus.Ready, channelRows)

private fun channel(channelId: String, demo: Boolean): ChatChannelState {
    if (demo && channelId == ChannelId) {
        val illustrated = listOf(
            ChatTopicRow("topic-0", "Синхронизация", "Сверили план на неделю", "Анна Волкова",
                unreadCount = 11, color = Color(0xFFFFCC00), selected = true, notificationMode = "default"),
            ChatTopicRow("topic-1", "Релиз Android", "Сборка готова для проверки", "Павел Орлов",
                unreadCount = 7, color = Color(0xFFFF4B52), notificationMode = "follow"),
            ChatTopicRow("topic-2", "Дизайн-ревью", "Обновила макеты чата", "Мария Лебедева",
                hasMention = true, color = Color(0xFF9276ED), notificationMode = "default"),
            ChatTopicRow("topic-3", "Вопросы команды", "Ответы собраны в документе", "Илья Соколов",
                unreadCount = 4, color = Color(0xFF4A9FE2), passiveUnread = true, notificationMode = "mute"),
            ChatTopicRow("topic-4", "Ноябрьская встреча", "Итоги отправлены", "Вы",
                color = Color(0xFF77AF79), done = true),
        )
        return ChatChannelState("Команда продукта", "5 участников, 2 в сети", ChannelId, "", ChatCatalogStatus.Ready, illustrated)
    }
    val topics = if (channelId == ChannelId) List(32) { index ->
        ChatTopicRow("topic-$index", topicTitle(index), preview = "Обсудим на встрече", previewAuthor = "Анна Волкова",
            unreadCount = if (index < 3) 12 - index else 0, hasMention = index == 2,
            color = listOf(Color(0xFFFFCC00), Color(0xFFFF4B52), Color(0xFF9276ED), Color(0xFF4A9FE2))[index % 4])
    } else listOf(ChatTopicRow("news", "Новости", "Доступен новый план", "Павел Орлов"))
    return ChatChannelState(channelRows.first { it.target == ChatCatalogTarget.Channel(channelId) }.title,
        null, channelId, "", ChatCatalogStatus.Ready, topics)
}

/** Изображения для демонстрации экспортированы из мобильного макета через Figma Bridge. */
private fun demoCatalog(): ChatCatalogState {
    val assets = InstrumentationRegistry.getInstrumentation().context.assets
    val photos = listOf("sunset", "blue", "forest", "meadow").map { name ->
        assets.open("topic-drawer/$name.png").use { requireNotNull(BitmapFactory.decodeStream(it)).asImageBitmap() }
    }
    val rows = listOf(
        ChatCatalogRow(ChatCatalogTarget.Direct("demo-anna"), "Анна Волкова", avatar = photos[0], unreadCount = 4),
        ChatCatalogRow(ChatCatalogTarget.Channel(OtherChannelId), "Рабочий чат", avatar = photos[1], unreadCount = 3),
        ChatCatalogRow(ChatCatalogTarget.Direct("demo-ilya"), "Илья Соколов", avatar = photos[2]),
        ChatCatalogRow(ChatCatalogTarget.Channel(ChannelId), "Команда продукта", avatar = photos[3], unreadCount = 23),
        ChatCatalogRow(ChatCatalogTarget.Direct("demo-maria"), "Мария Лебедева", avatar = photos[0], unreadCount = 4),
        ChatCatalogRow(ChatCatalogTarget.Direct("demo-pavel"), "Павел Орлов", avatar = photos[1], unreadCount = 3),
        ChatCatalogRow(ChatCatalogTarget.Direct("demo-elena"), "Елена Романова", avatar = photos[2]),
    )
    val folders = listOf(ChatCatalogFolder(null, "Все чаты", 58), ChatCatalogFolder("demo-product", "Продукт", 23),
        ChatCatalogFolder("demo-team", "Команда"))
    return ChatCatalogState("", folders, "demo-product", ChatCatalogStatus.Ready, rows)
}

private fun topicTitle(index: Int): String = when (index) {
    0 -> "Синхронизация"
    1 -> "Релиз Android"
    2 -> "Дизайн-ревью"
    3 -> "Вопросы команды"
    else -> "Тема ${index + 1}"
}
