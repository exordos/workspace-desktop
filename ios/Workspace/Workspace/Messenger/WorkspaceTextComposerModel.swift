import Foundation
import Observation

enum WorkspaceTextComposerAvailability: Equatable {
    case checking
    case ready
    case unavailable
}

enum WorkspaceTextComposerFailure: Error, Equatable {
    case unavailable
    case invalidMessage
    case queueWriteFailed

    var message: String {
        switch self {
        case .unavailable:
            String(localized: "Sending is unavailable in this conversation.")
        case .invalidMessage:
            String(localized: "This message can’t be sent. Edit it and try again.")
        case .queueWriteFailed:
            String(localized: "Couldn’t queue the message. Try again.")
        }
    }
}

/// Черновик живёт в памяти экрана одного маршрута, включая владельца и поколение.
@MainActor
@Observable
final class WorkspaceTextComposerModel {
    let route: WorkspaceHistoryRoute
    private(set) var draft = ""
    private(set) var availability: WorkspaceTextComposerAvailability = .checking
    private(set) var failure: WorkspaceTextComposerFailure?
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
        availability == .ready && (hasMessage || includesAttachment) && !isSubmitting && failure != .invalidMessage
    }

    func updateAvailability(_ availability: WorkspaceTextComposerAvailability) {
        guard !isInvalidated else { return }
        self.availability = availability
    }

    func edit(_ text: String) {
        guard !isInvalidated, text != draft else { return }
        draft = text
        revision = UUID()
        failure = nil
    }

    /// Отправляет исходный текст. Ядро возвращает UUID после записи в очередь.
    func submit(includesAttachment: Bool = false, sendText: (String) async throws -> String) async {
        guard canSubmit(includesAttachment: includesAttachment) else { return }
        let submission = UUID()
        let submittedRevision = revision
        let markdown = draft
        activeSubmission = submission
        failure = nil
        defer {
            if activeSubmission == submission {
                activeSubmission = nil
            }
        }

        do {
            _ = try await sendText(markdown)
            guard activeSubmission == submission, revision == submittedRevision else { return }
            edit("")
        } catch {
            guard activeSubmission == submission, revision == submittedRevision else { return }
            failure = (error as? WorkspaceTextComposerFailure) ?? .queueWriteFailed
        }
    }

    /// Сбрасывает состояние при потере доступа и игнорирует запоздавший ответ очереди.
    func invalidate() {
        isInvalidated = true
        availability = .unavailable
        activeSubmission = nil
        revision = UUID()
        draft = ""
        failure = nil
    }
}
