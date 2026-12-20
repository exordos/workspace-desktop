import Foundation
import Observation

enum WorkspaceTextComposerAvailability: Equatable {
    case checking
    case ready
    case unavailable
    case encryptedReady
    case encryptedLocked

    var canType: Bool { self == .ready || self == .encryptedReady }
}

enum WorkspaceTextComposerFailure: Error, Equatable {
    case unavailable
    case invalidMessage
    case queueWriteFailed
    case draftDestinationChanged
    case quoteUnavailable

    var message: String {
        switch self {
        case .unavailable, .draftDestinationChanged:
            String(localized: "Sending is unavailable in this conversation.")
        case .invalidMessage:
            String(localized: "This message can’t be sent. Edit it and try again.")
        case .quoteUnavailable:
            String(localized: "The quoted message is unavailable. Try again or remove the quote.")
        case .queueWriteFailed:
            String(localized: "Couldn’t queue the message. Try again.")
        }
    }
}

/// Локальные команды той подписки, которая подтвердила тему и владельца.
struct WorkspaceTextDraftSource: Sendable {
    typealias Loaded = @MainActor @Sendable (Result<MobileTextDraft?, Error>) -> Void
    typealias Saved = @MainActor @Sendable (Result<MobileTextDraftVersion, Error>) -> Void

    let load: @Sendable (@escaping Loaded) -> Void
    let save: @Sendable (String, String?, @escaping Saved) -> Void
    let send: @Sendable (String, MobileTextDraftVersion?, String?) async throws -> String
}

/// Запись, чтение и закрытие идут на одной очереди в порядке поступления.
final class WorkspaceTextDraftIO: @unchecked Sendable {
    private static let queue = DispatchQueue(label: "Workspace.TextDraft", qos: .userInitiated)
    private let history: MobileHistorySubscription
    // Доступ к версии есть только из блоков этой очереди.
    private var version: MobileTextDraftVersion?

    init(history: MobileHistorySubscription) {
        self.history = history
    }

    func load(_ completion: @escaping WorkspaceTextDraftSource.Loaded) {
        Self.queue.async {
            let result = Result {
                let draft = try self.history.readTextDraft()
                self.version = draft?.version
                return draft
            }
            Task { @MainActor in completion(result) }
        }
    }

    func save(_ markdown: String, replySource: String?, _ completion: @escaping WorkspaceTextDraftSource.Saved) {
        Self.queue.async {
            let result = Result {
                let version = try self.history.saveComposerDraft(markdown: markdown, previous: self.version, replySource: replySource)
                self.version = version
                return version
            }
            Task { @MainActor in completion(result) }
        }
    }

    func close() {
        Self.queue.async { self.history.close() }
    }
}

/// Поле ввода одного маршрута. Текст и версия сохраняются в Core.
@MainActor
@Observable
final class WorkspaceTextComposerModel {
    let route: WorkspaceHistoryRoute
    private(set) var draft = ""
    private(set) var replySource: String?
    private(set) var replySelection = UUID()
    private(set) var availability: WorkspaceTextComposerAvailability = .checking
    private(set) var failure: WorkspaceTextComposerFailure?
    private(set) var hasDraftWriteFailure = false
    @ObservationIgnored private var draftSource: WorkspaceTextDraftSource?
    @ObservationIgnored private var storedVersion: MobileTextDraftVersion?
    @ObservationIgnored private var restoredFor: WorkspaceTextComposerAvailability?
    @ObservationIgnored private var requestedAvailability: WorkspaceTextComposerAvailability = .checking
    @ObservationIgnored private var binding = UUID()
    @ObservationIgnored private var restore: UUID?
    private var pendingSave: UUID?
    @ObservationIgnored private var hasUnsavedEdit = false
    private var revision = UUID()
    private var activeSubmission: UUID?
    private var isInvalidated = false

    init(route: WorkspaceHistoryRoute) {
        self.route = route
    }

    var hasMessage: Bool {
        !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var isSubmitting: Bool {
        activeSubmission != nil
    }

    var canSubmit: Bool {
        canSubmit(includesAttachment: false)
    }

    /// Готовый файл разрешает поставить сообщение в очередь с пустой подписью.
    func canSubmit(includesAttachment: Bool) -> Bool {
        availability.canType && (hasMessage || includesAttachment) && !isSubmitting
            && failure != .invalidMessage && !hasDraftWriteFailure && pendingSave == nil
    }

    func updateAvailability(_ availability: WorkspaceTextComposerAvailability) {
        guard !isInvalidated else { return }
        let previousAvailability = requestedAvailability
        requestedAvailability = availability
        if availability == .encryptedReady || availability == .encryptedLocked {
            if previousAvailability != availability {
                restore = nil
                restoredFor = nil
                pendingSave = nil
                storedVersion = nil
                replySource = nil
                draft = ""
                hasUnsavedEdit = false
                hasDraftWriteFailure = false
            }
            self.availability = availability
            return
        }
        if previousAvailability == .encryptedReady || previousAvailability == .encryptedLocked {
            draft = ""
            revision = UUID()
        }
        if let draftSource, availability != .checking, restoredFor != availability {
            if previousAvailability == availability, restore != nil { return }
            self.availability = availability == .ready ? .checking : availability
            let attempt = UUID()
            restore = attempt
            let binding = self.binding
            draftSource.load { [weak self] result in
                guard let self, self.binding == binding, self.restore == attempt,
                      self.requestedAvailability == availability else { return }
                self.restore = nil
                switch result {
                case let .success(restored):
                    if !self.hasUnsavedEdit {
                        self.draft = restored?.markdown ?? ""
                        self.replySource = restored?.replySource
                        self.storedVersion = restored?.version
                    }
                    self.restoredFor = availability
                    self.availability = availability
                    self.hasDraftWriteFailure = false
                    if availability == .ready, self.hasUnsavedEdit {
                        self.retryDraftSave()
                    }
                case .failure:
                    self.hasDraftWriteFailure = availability == .ready
                }
            }
        } else {
            if availability == .checking { restore = nil }
            self.availability = availability
        }
    }

    /// Привязывает запись к исходной подписке до того, как поле станет доступным.
    func bindDraftSource(_ source: WorkspaceTextDraftSource?) {
        draftSource = source
        restoredFor = nil
        restore = nil
        pendingSave = nil
        binding = UUID()
        activeSubmission = nil
        revision = UUID()
    }

    func edit(_ text: String) {
        guard !isInvalidated, text != draft else { return }
        draft = text
        draftChanged()
    }

    /// Превращает текущий ввод в ответ. Удаление цитаты оставляет текст в поле.
    func selectReply(_ source: String?) {
        guard !isInvalidated, !isSubmitting, replySource != source,
              availability == .ready || source == nil else { return }
        replySource = source
        if source != nil { replySelection = UUID() }
        draftChanged()
    }

    /// Убирает защищённый ввод при уходе с экрана или в фон.
    func clearProtectedInput() {
        guard availability == .encryptedReady || availability == .encryptedLocked else { return }
        draft = ""
        replySource = nil
        revision = UUID()
        activeSubmission = nil
    }

    /// Обновляет версию при смене текста или источника ответа.
    private func draftChanged() {
        revision = UUID()
        failure = nil
        if restoredFor == .ready {
            hasUnsavedEdit = true
            retryDraftSave()
        }
    }

    /// Повторяет локальную запись того же текста и держит его в поле при ошибке.
    func retryDraftSave() {
        guard !isInvalidated, let draftSource else { return }
        guard restoredFor == .ready else {
            updateAvailability(requestedAvailability)
            return
        }
        let write = UUID()
        let binding = self.binding
        pendingSave = write
        draftSource.save(draft, replySource) { [weak self] result in
            guard let self, self.binding == binding, self.pendingSave == write else { return }
            self.pendingSave = nil
            switch result {
            case let .success(version):
                self.storedVersion = version
                self.hasUnsavedEdit = false
                self.hasDraftWriteFailure = false
            case .failure:
                self.hasDraftWriteFailure = true
            }
        }
    }

    /// Отправляет исходный текст. Ядро возвращает UUID после записи в очередь.
    func submit(
        includesAttachment: Bool = false,
        sendDraft: ((String, MobileTextDraftVersion?, String?) async throws -> String)? = nil,
        sendText: (String) async throws -> String
    ) async {
        guard canSubmit(includesAttachment: includesAttachment) else { return }
        let submission = UUID()
        let submittedRevision = revision
        let markdown = draft
        let submittedVersion = storedVersion
        let submittedReply = replySource
        activeSubmission = submission
        failure = nil
        defer {
            if activeSubmission == submission {
                activeSubmission = nil
            }
        }

        do {
            if availability == .encryptedReady {
                _ = try await sendText(markdown)
            } else if let sendDraft {
                _ = try await sendDraft(markdown, submittedVersion, submittedReply)
            } else if let draftSource {
                _ = try await draftSource.send(markdown, submittedVersion, submittedReply)
            } else {
                _ = try await sendText(markdown)
            }
            guard activeSubmission == submission, revision == submittedRevision else { return }
            // Core очистил принятую версию в транзакции записи очереди.
            draft = ""
            replySource = nil
            revision = UUID()
        } catch {
            guard activeSubmission == submission else { return }
            let reason = (error as? WorkspaceTextComposerFailure) ?? .queueWriteFailed
            if revision == submittedRevision {
                failure = reason
            }
            if reason == .draftDestinationChanged {
                // Core уже подтвердил новую тему. Последний ввод мог сохраниться в прежней.
                hasUnsavedEdit = true
                retryDraftSave()
            }
        }
    }

    /// Сбрасывает состояние при потере доступа и игнорирует запоздавший ответ очереди.
    func invalidate() {
        isInvalidated = true
        availability = .unavailable
        activeSubmission = nil
        revision = UUID()
        draft = ""
        replySource = nil
        failure = nil
        hasDraftWriteFailure = false
        hasUnsavedEdit = false
        bindDraftSource(nil)
        storedVersion = nil
    }
}


/// Работает с диапазонами UTF-16, которые возвращает системный редактор.
enum WorkspaceComposerTextRanges {
    /// Находит запрос упоминания непосредственно перед курсором.
    static func mention(_ text: String, selection: NSRange) -> (text: String, range: NSRange)? {
        let value = text as NSString
        guard selection.length == 0, selection.location != NSNotFound,
              selection.location <= value.length else { return nil }
        let prefix = value.substring(to: selection.location)
        guard let range = prefix.range(of: #"(?<!\S)@[\p{L}\p{N}_.-]*$"#, options: .regularExpression) else { return nil }
        return (String(prefix[range].dropFirst()), NSRange(range, in: prefix))
    }

    /// Оборачивает выделение и возвращает его новый диапазон.
    static func formatted(_ text: String, selection: NSRange, marker: String) -> (text: String, selection: NSRange)? {
        let value = text as NSString
        guard selection.location != NSNotFound, selection.location <= value.length,
              selection.length <= value.length - selection.location else { return nil }
        let selected = value.substring(with: selection)
        let result = value.replacingCharacters(in: selection, with: marker + selected + marker)
        return (result, NSRange(location: selection.location + (marker as NSString).length, length: selection.length))
    }
}
