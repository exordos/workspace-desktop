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
    case openQuoteCodeFence
    case queueWriteFailed
    case draftDestinationChanged
    case quoteUnavailable

    var message: String {
        switch self {
        case .unavailable, .draftDestinationChanged:
            workspaceLocalized("Sending is unavailable in this conversation.")
        case .openQuoteCodeFence:
            workspaceLocalized("Close the code block in the earlier reply before sending.")
        case .invalidMessage:
            workspaceLocalized("This message can’t be sent. Edit it and try again.")
        case .quoteUnavailable:
            workspaceLocalized("The quoted message is unavailable. Try again or remove the quote.")
        case .queueWriteFailed:
            workspaceLocalized("Couldn’t queue the message. Try again.")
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
    var loadQuotes: (@Sendable () async throws -> MobileQuoteDraft?)? = nil
    var saveQuotes: (@Sendable (MobileQuoteDraft, @escaping Saved) -> Void)? = nil
    var sendQuotes: (@Sendable (MobileQuoteDraft) async throws -> String)? = nil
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

    /// Читает вкладки после загрузки основной версии черновика.
    func loadQuotes() async throws -> MobileQuoteDraft? {
        try await withCheckedThrowingContinuation { continuation in
            Self.queue.async { continuation.resume(with: Result { try self.history.readQuoteDraft(expected: self.version) }) }
        }
    }

    /// Сохраняет вкладки в той же очереди, что обычный текст.
    func saveQuotes(_ draft: MobileQuoteDraft, _ completion: @escaping WorkspaceTextDraftSource.Saved) {
        Self.queue.async {
            let result = Result {
                let version = try self.history.saveQuoteDraft(draft: draft, previous: self.version)
                self.version = version
                return version
            }
            Task { @MainActor in completion(result) }
        }
    }

    /// Передаёт очереди последнюю сохранённую версию вкладок.
    func sendQuotes(_ draft: MobileQuoteDraft) async throws -> String {
        let version = await withCheckedContinuation { continuation in
            Self.queue.async { continuation.resume(returning: self.version) }
        }
        return try await history.sendQuoteDraft(draft: draft, version: version)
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
    private(set) var quoteTabs: [MobileQuoteTab] = []
    private(set) var activeQuote: String?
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
            || quoteTabs.contains { $0.id != activeQuote && !$0.answer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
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
                switch result {
                case let .success(restored):
                    let finish: @MainActor (MobileQuoteDraft?) -> Void = { [weak self] quotes in
                        guard let self, self.binding == binding, self.restore == attempt,
                              self.requestedAvailability == availability else { return }
                        self.restore = nil
                        if !self.hasUnsavedEdit {
                            self.draft = restored?.markdown ?? ""
                            self.replySource = restored?.replySource
                            self.storedVersion = restored?.version
                            self.quoteTabs = []
                            self.activeQuote = nil
                            if let quotes, quotes.tabs.count > 1 || quotes.tabs.first?.fragment != nil {
                                self.quoteTabs = quotes.tabs
                                self.activeQuote = quotes.active
                                self.replySource = quotes.tabs.first(where: { $0.id == quotes.active })?.messageId
                                self.draft = quotes.tabs.first(where: { $0.id == quotes.active })?.answer ?? ""
                            }
                        }
                        self.restoredFor = availability
                        self.availability = availability
                        self.hasDraftWriteFailure = false
                        if availability == .ready, self.hasUnsavedEdit { self.retryDraftSave() }
                    }
                    if availability == .ready, let loadQuotes = draftSource.loadQuotes {
                        Task { @MainActor [weak self] in
                            do { finish(try await loadQuotes()) }
                            catch {
                                guard let self, self.binding == binding, self.restore == attempt else { return }
                                self.restore = nil
                                self.hasDraftWriteFailure = true
                            }
                        }
                    } else {
                        finish(nil)
                    }
                case .failure:
                    self.restore = nil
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
        quoteTabs = []
        activeQuote = nil
        replySource = source
        if source != nil { replySelection = UUID() }
        draftChanged()
    }

    /// Добавляет целый оригинал или выделенный фрагмент к текущему ответу.
    func addQuote(_ source: String, fragment: String? = nil) {
        guard !isInvalidated, !isSubmitting, availability == .ready else { return }
        // Повторный выбор целого ответа оставляет прежний формат черновика.
        if quoteTabs.isEmpty, fragment == nil, replySource == source { return }
        if quoteTabs.isEmpty, let replySource {
            let id = UUID().uuidString
            quoteTabs = [MobileQuoteTab(id: id, messageId: replySource, fragment: nil, answer: draft, creation: 0)]
            activeQuote = id
        }
        guard !quoteTabs.contains(where: { $0.messageId == source && $0.fragment == fragment }) else { return }
        // Перед переключением сохраняем ввод текущей вкладки.
        updateActiveQuote()
        let creation: UInt64
        if let latest = quoteTabs.map(\.creation).max() {
            let next = latest.addingReportingOverflow(1)
            guard !next.overflow else { return }
            creation = next.partialValue
        } else {
            creation = 0
        }
        let id = UUID().uuidString
        quoteTabs.append(MobileQuoteTab(id: id, messageId: source, fragment: fragment,
                                        answer: quoteTabs.isEmpty ? draft : "", creation: creation))
        activeQuote = id
        replySource = source
        draft = quoteTabs.last?.answer ?? ""
        replySelection = UUID()
        draftChanged()
    }

    /// Переключает ввод между вкладками цитат.
    func selectQuote(_ id: String) {
        guard !isSubmitting, id != activeQuote,
              let next = quoteTabs.first(where: { $0.id == id }) else { return }
        updateActiveQuote()
        activeQuote = id
        replySource = next.messageId
        draft = next.answer
        replySelection = UUID()
        draftChanged()
    }

    /// Удаляет одну цитату и выбирает соседнюю вкладку при необходимости.
    func removeQuote(_ id: String) {
        guard !isSubmitting, let index = quoteTabs.firstIndex(where: { $0.id == id }) else { return }
        updateActiveQuote()
        let wasActive = activeQuote == id
        quoteTabs.remove(at: index)
        if quoteTabs.isEmpty {
            activeQuote = nil
            replySource = nil
        } else if wasActive {
            let next = quoteTabs[min(index, quoteTabs.count - 1)]
            activeQuote = next.id
            replySource = next.messageId
            draft = next.answer
        }
        replySelection = UUID()
        draftChanged()
    }

    /// Сохраняет текст активной вкладки в снимке.
    private func updateActiveQuote() {
        if let index = quoteTabs.firstIndex(where: { $0.id == activeQuote }) {
            quoteTabs[index].answer = draft
        }
    }

    /// Возвращает полный снимок цитат с текущим вводом.
    private func quoteSnapshot() -> MobileQuoteDraft? {
        guard let activeQuote, !quoteTabs.isEmpty else { return nil }
        updateActiveQuote()
        return MobileQuoteDraft(active: activeQuote, tabs: quoteTabs)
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
        let complete: WorkspaceTextDraftSource.Saved = { [weak self] result in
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
        if let snapshot = quoteSnapshot(), let save = draftSource.saveQuotes {
            save(snapshot, complete)
        } else {
            draftSource.save(draft, replySource, complete)
        }
    }

    /// Отправляет исходный текст. Ядро возвращает UUID после записи в очередь.
    func submit(
        includesAttachment: Bool = false,
        sendDraft: ((String, MobileTextDraftVersion?, String?) async throws -> String)? = nil,
        sendText: (String) async throws -> String
    ) async {
        guard canSubmit(includesAttachment: includesAttachment) else { return }
        if includesAttachment && !quoteTabs.isEmpty {
            failure = .quoteUnavailable
            return
        }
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
            } else if let snapshot = quoteSnapshot(), let send = draftSource?.sendQuotes, !includesAttachment {
                _ = try await send(snapshot)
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
            quoteTabs = []
            activeQuote = nil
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
        quoteTabs = []
        activeQuote = nil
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
