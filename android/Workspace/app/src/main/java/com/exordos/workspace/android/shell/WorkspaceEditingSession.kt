package com.exordos.workspace.android.shell

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.exordos.workspace.android.auth.WorkspaceOwnAvatarMutation
import com.exordos.workspace.android.calendar.CalendarCreationState
import com.exordos.workspace.android.calendar.CalendarEditorRoute
import com.exordos.workspace.android.calendar.CalendarEditorState
import com.exordos.workspace.android.calendar.CalendarMoveState
import com.exordos.workspace.android.chat.ChatDraftSession
import com.exordos.workspace.android.chat.ChatForwardState
import com.exordos.workspace.android.chat.ChatPollSubmission
import com.exordos.workspace.android.chat.ChatStickerSubmission
import com.exordos.workspace.android.mail.MailDraftEditorState
import com.exordos.workspace.android.mail.MailEditorRoute
import com.exordos.workspace.android.mail.WorkspaceMailFolderCreation
import com.exordos.workspace.android.mail.WorkspaceMailboxConnection
import java.util.UUID
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import uniffi.workspace_android.CalendarDayEntry
import uniffi.workspace_android.ChatPreparedPoll
import uniffi.workspace_android.OwnerContext
import uniffi.workspace_android.WorkspaceProfile

/** Удерживает редакторы только в памяти текущего рабочего показа, независимо от Activity. */
internal class WorkspaceEditingSession(
    val profile: WorkspaceProfile,
    val owner: OwnerContext,
    val generation: ULong,
) {
    val presentationKey = presentations.incrementAndGet()
    private val job = SupervisorJob()
    val scope = CoroutineScope(job + Dispatchers.Main.immediate)
    val ownAvatar = WorkspaceOwnAvatarMutation()
    val mailFolderCreation = WorkspaceMailFolderCreation()
    val mailboxConnection = WorkspaceMailboxConnection()
    private val chatDrafts = mutableStateMapOf<Pair<String, String?>, ChatDraftSession>()
    private val chatForwards = mutableMapOf<Pair<String, String?>, ChatForwardState>()
    private val callCreations = mutableMapOf<Pair<String, String?>, String>()
    private var revokeCall: (() -> Unit)? = null
    private val chatPolls = mutableMapOf<Pair<String, String?>, ChatPollSubmission<ChatPreparedPoll>>()
    private val chatStickerSubmissions = mutableMapOf<Pair<String, String?>, ChatStickerSubmission>()
    var mailRoute by mutableStateOf<MailEditorRoute?>(null)
        private set
    var mailDraft by mutableStateOf<MailDraftEditorState?>(null)
        private set
    var calendarRoute by mutableStateOf<CalendarEditorRoute?>(null)
        private set
    var calendarDraft by mutableStateOf<CalendarEditorState?>(null)
        private set
    var calendarResult by mutableStateOf<CalendarDayEntry?>(null)
        private set
    val calendarCreation = CalendarCreationState()
    private val calendarMoves = mutableMapOf<String, CalendarMoveState>()

    val editorVisible: Boolean get() = mailRoute != null || calendarRoute != null

    // Внешняя ссылка может сменить аккаунт, пока чат ещё сохраняет последнее изменение.
    val blocksIncomingLink: Boolean
        get() = editorVisible || mailFolderCreation.busy || mailboxConnection.busy ||
            chatDrafts.values.any { it.needsFlush || it.sending }

    fun chatDraft(streamId: String, topicId: String?): ChatDraftSession =
        chatDrafts.getOrPut(streamId to topicId) { ChatDraftSession() }

    fun chatForward(streamId: String, topicId: String?): ChatForwardState =
        chatForwards.getOrPut(streamId to topicId) { ChatForwardState() }

    /** Один UUID для повтора создания звонка в той же истории и показе. */
    fun callCreationId(streamId: String, topicId: String?): String =
        callCreations.getOrPut(streamId to topicId) { UUID.randomUUID().toString() }

    fun confirmCallCreated(streamId: String, topicId: String?, id: String) {
        callCreations.remove(streamId to topicId, id)
    }

    /** Отзывает звонок сразу при смене аккаунта, до грядущего обновления Compose. */
    fun trackCall(revoke: () -> Unit) {
        revokeCall?.invoke()
        revokeCall = revoke
    }

    fun untrackCall(revoke: () -> Unit) {
        if (revokeCall === revoke) revokeCall = null
    }

    fun chatPoll(streamId: String, topicId: String?): ChatPollSubmission<ChatPreparedPoll> =
        chatPolls.getOrPut(streamId to topicId) { ChatPollSubmission(ChatPreparedPoll::close) }

    fun chatStickerSubmission(streamId: String, topicId: String?): ChatStickerSubmission =
        chatStickerSubmissions.getOrPut(streamId to topicId) { ChatStickerSubmission() }

    fun releaseChatDraft(streamId: String, topicId: String?, draft: ChatDraftSession) {
        val key = streamId to topicId
        if (chatDrafts[key] === draft) chatDrafts.remove(key)
    }

    val active: Boolean get() = job.isActive

    fun openMail(route: MailEditorRoute) {
        closeMail()
        mailRoute = route
    }

    fun retainMail(route: MailEditorRoute, draft: MailDraftEditorState) {
        if (job.isActive && mailRoute == route && mailDraft == null) mailDraft = draft
        else draft.close()
    }

    fun closeMail() {
        mailDraft?.close()
        mailDraft = null
        mailRoute = null
    }

    fun openCalendar(route: CalendarEditorRoute, draft: CalendarEditorState) {
        closeCalendar()
        calendarRoute = route
        calendarDraft = draft
    }

    fun completeCalendar(draft: CalendarEditorState, result: CalendarDayEntry) {
        if (calendarDraft !== draft) return
        calendarResult = result
        closeCalendar()
    }

    fun consumeCalendarResult(result: CalendarDayEntry) {
        if (calendarResult == result) calendarResult = null
    }

    fun calendarMove(eventId: String): CalendarMoveState = calendarMoves.getOrPut(eventId) { CalendarMoveState() }

    fun releaseCalendarMove(eventId: String, state: CalendarMoveState) {
        if (!state.busy && state.pending == null && state.result == null) calendarMoves.remove(eventId, state)
    }

    fun closeCalendar() {
        calendarDraft?.close()
        calendarDraft = null
        calendarRoute = null
    }

    fun close() {
        val call = revokeCall
        revokeCall = null
        call?.invoke()
        scope.cancel()
        calendarMoves.clear()
        chatDrafts.clear()
        chatForwards.clear()
        callCreations.clear()
        chatPolls.values.forEach { it.close() }
        chatPolls.clear()
        chatStickerSubmissions.clear()
        mailboxConnection.close()
        closeMail()
        closeCalendar()
        calendarResult = null
    }

    private companion object {
        val presentations = AtomicLong()
    }
}
