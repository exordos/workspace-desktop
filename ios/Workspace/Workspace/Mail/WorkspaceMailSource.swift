import Foundation

/// Единственная точка подключения списка входящих для выбранного сеанса.
struct WorkspaceMailSource: Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let loadInbox: @Sendable () async throws -> WorkspaceMailInbox
    var compose: WorkspaceMailComposeSource? = nil
}

/// Ядро отличает отсутствие настройки от настроенного, но пустого ящика.
enum WorkspaceMailInbox: Sendable {
    case unconfigured
    case page(WorkspaceMailPage)
}

/// Строки в порядке ядра и команда продолжения с его непрозрачным курсором.
struct WorkspaceMailPage: Sendable {
    let rows: [WorkspaceMailRow]
    let next: (@Sendable () async throws -> WorkspaceMailPage)?
}

/// Список передаёт в чтение только ссылку исходной строки из этого сеанса.
struct WorkspaceMailRow: Identifiable, Sendable {
    let id: String
    let from: String
    let subject: String?
    let preview: String?
    let date: Date?
    let isRead: Bool
    let loadDetail: @Sendable () async throws -> WorkspaceMailDetail
}

/// Содержимое передаётся готовым обычным текстом без ресурсов письма.
struct WorkspaceMailDetail: Sendable {
    let from: String
    let subject: String?
    let date: Date?
    let to: [String]
    let cc: [String]
    let body: String?
    var safeHTML: String? = nil
    var imageRefs: [WorkspaceMailImageReference] = []
    var loadRemoteImage: (@Sendable (String) async -> Data?)? = nil
}

/// Ссылка на картинку из очищенного документа письма.
struct WorkspaceMailImageReference: Sendable {
    let index: UInt32
    let remoteURL: String?
    let inlinePng: (@Sendable () async -> Data?)?
}

/// Причины, которые меняют доступность повторной попытки.
enum WorkspaceMailSourceError: Error, Equatable {
    case denied
    case staleSession
    case notFound
    case unavailable
}

extension WorkspaceMailSource {
    /// Привязывает все чтения к подтверждённому владельцу и поколению из оболочки.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        let reader = WorkspaceLiveMailReader(auth: auth, owner: owner, generation: generation)
        let scopeID = WorkspaceSignedInScope(context: owner, generation: generation, projectName: nil).id
        return Self(scopeID: scopeID, loadInbox: { try await reader.loadInbox() }, compose: .live(auth: auth, owner: owner, generation: generation))
    }
}

/// Держит ссылки ядра в замыканиях, доступных только из исходного списка.
private struct WorkspaceLiveMailReader: Sendable {
    let auth: MobileAuth
    let owner: OwnerContext
    let generation: UInt64

    func loadInbox() async throws -> WorkspaceMailInbox {
        do {
            switch try await auth.loadMailInbox(owner: owner, generation: generation) {
            case .unconfigured: return .unconfigured
            case let .page(page): return .page(mapPage(page))
            }
        } catch {
            throw mapError(error)
        }
    }

    private func loadMore(_ cursor: MobileMailCursor) async throws -> WorkspaceMailPage {
        do {
            return mapPage(try await auth.loadMoreMail(owner: owner, generation: generation, cursor: cursor))
        } catch {
            throw mapError(error)
        }
    }

    private func loadDetail(_ message: MobileMailMessageRef) async throws -> WorkspaceMailDetail {
        do {
            let item = try await auth.loadMailMessage(owner: owner, generation: generation, message: message)
            return WorkspaceMailDetail(
                from: item.row.fromAddress,
                subject: item.row.subject,
                date: mailDate(item.row),
                to: item.toAddresses,
                cc: item.ccAddresses,
                body: item.body,
                safeHTML: item.safeHtml,
                imageRefs: item.imageRefs.map { reference in
                    let inline: (@Sendable () async -> Data?)?
                    if let urn = reference.inlineUrn {
                        inline = {
                            guard let bytes = try? await auth.loadMailInlineImage(
                                owner: owner, generation: generation, message: message, urn: urn
                            ) else { return nil }
                            return Data(bytes)
                        }
                    } else {
                        inline = nil
                    }
                    return WorkspaceMailImageReference(
                        index: reference.index, remoteURL: reference.remoteUrl, inlinePng: inline
                    )
                }
            )
        } catch {
            throw mapError(error)
        }
    }

    /// Привязывает продолжение и чтение к непрозрачным ссылкам ядра.
    private func mapPage(_ page: MobileMailPage) -> WorkspaceMailPage {
        let next: (@Sendable () async throws -> WorkspaceMailPage)?
        if let cursor = page.next {
            next = { try await loadMore(cursor) }
        } else {
            next = nil
        }

        let rows = page.rows.map { row in
            WorkspaceMailRow(
                id: row.id,
                from: row.fromAddress,
                subject: row.subject,
                preview: row.preview,
                date: mailDate(row),
                isRead: row.read,
                loadDetail: { [message = row.message] in try await loadDetail(message) }
            )
        }
        return WorkspaceMailPage(rows: rows, next: next)
    }

    /// Использует время отправки, если оно доступно, иначе дату записи.
    private func mailDate(_ row: MobileMailRow) -> Date? {
        row.sentAt.flatMap(workspaceMessengerDate) ?? workspaceMessengerDate(row.createdAt)
    }

    /// UI получает только известный класс ошибки без деталей транспорта.
    private func mapError(_ error: any Error) -> WorkspaceMailSourceError {
        switch error as? MobileMailError {
        case .Denied: .denied
        case .StaleSession: .staleSession
        case .NotFound: .notFound
        case .Unavailable, .Uncertain, .Conflict, .Unsupported, nil: .unavailable
        }
    }
}

/// Команды почты одного входа для формы и списка исходящих.
struct WorkspaceMailComposeSource: Sendable {
    let senders: @Sendable () async throws -> [WorkspaceMailSender]
    let save: @Sendable (String, String, WorkspaceMailForm, WorkspaceMailForm?) async throws -> Void
    let send: @Sendable (String, String, WorkspaceMailForm) async throws -> Void
    let outgoing: @Sendable (String) async throws -> WorkspaceOutgoingPage
    let copy: @Sendable (String, String) async throws -> WorkspaceMailForm
    let drafts: @Sendable (String) async throws -> WorkspaceDraftPage
    let pending: @Sendable (String, String) async throws -> Bool
}

/// Адрес подключённого отправителя.
struct WorkspaceMailSender: Identifiable, Sendable {
    let id: String
    let address: String
}

/// Текстовые поля формы, которые сверяются с сохранённым черновиком.
struct WorkspaceMailForm: Equatable, Sendable {
    var to: [String] = []
    var cc: [String] = []
    var bcc: [String] = []
    var subject = ""
    var body = ""

    /// Преобразует поля в тип общей почтовой границы.
    var native: MobileMailFields {
        MobileMailFields(to: to, cc: cc, bcc: bcc, subject: subject, body: body)
    }

    /// Возвращает редакцию, полученную от сервера.
    init(_ fields: MobileMailFields) {
        to = fields.to
        cc = fields.cc
        bcc = fields.bcc
        subject = fields.subject
        body = fields.body
    }

    init() {}
}

/// Строка исходящих конкретного отправителя.
struct WorkspaceOutgoingRow: Identifiable, Sendable {
    let id: String
    let subject: String
    let recipients: [String]
    let failed: Bool
}

/// Страница исходящих с продолжением исходного запроса.
struct WorkspaceOutgoingPage: Sendable {
    let rows: [WorkspaceOutgoingRow]
    let next: (@Sendable () async throws -> WorkspaceOutgoingPage)?
}

extension WorkspaceMailComposeSource {
    /// Передаёт операции в Core с владельцем текущего входа.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        let reader = WorkspaceLiveMailCompose(auth: auth, owner: owner, generation: generation)
        return Self(
            senders: { try await reader.senders() },
            save: { mailbox, id, form, expected in
                _ = try await auth.saveMailDraft(owner: owner, generation: generation, mailbox: mailbox,
                                             id: id, fields: form.native, expected: expected?.native)
            },
            send: { mailbox, id, form in
                try await auth.sendMailDraft(owner: owner, generation: generation, mailbox: mailbox,
                                             id: id, fields: form.native)
            },
            outgoing: { try await reader.outgoing($0, cursor: nil) },
            copy: { mailbox, id in
                WorkspaceMailForm(try await auth.failedMailCopy(owner: owner, generation: generation,
                                                                 mailbox: mailbox, id: id))
            },
            drafts: { try await reader.drafts($0, cursor: nil) },
            pending: { mailbox, id in
                try await auth.mailSendPending(owner: owner, generation: generation, mailbox: mailbox, id: id)
            }
        )
    }
}

/// Преобразует страницы исходящих и хранит параметры входа.
private struct WorkspaceLiveMailCompose: Sendable {
    let auth: MobileAuth
    let owner: OwnerContext
    let generation: UInt64

    func senders() async throws -> [WorkspaceMailSender] {
        try await auth.mailSenders(owner: owner, generation: generation).map {
            WorkspaceMailSender(id: $0.id, address: $0.address)
        }
    }

    /// Читает страницу черновиков с сохранением исходного UUID.
    func drafts(_ mailbox: String, cursor: MobileDraftCursor?) async throws -> WorkspaceDraftPage {
        let page = try await auth.mailDrafts(owner: owner, generation: generation, mailbox: mailbox, cursor: cursor)
        let next: (@Sendable () async throws -> WorkspaceDraftPage)?
        if let cursor = page.next {
            next = { try await drafts(mailbox, cursor: cursor) }
        } else {
            next = nil
        }
        return WorkspaceDraftPage(rows: page.rows.map {
            WorkspaceSavedDraft(id: $0.id, form: WorkspaceMailForm($0.fields))
        }, next: next)
    }

    func outgoing(_ mailbox: String, cursor: MobileOutgoingCursor?) async throws -> WorkspaceOutgoingPage {
        let page = try await auth.mailOutgoing(owner: owner, generation: generation, mailbox: mailbox, cursor: cursor)
        let next: (@Sendable () async throws -> WorkspaceOutgoingPage)?
        if let cursor = page.next {
            next = { try await outgoing(mailbox, cursor: cursor) }
        } else {
            next = nil
        }
        return WorkspaceOutgoingPage(rows: page.rows.map {
            WorkspaceOutgoingRow(id: $0.id, subject: $0.subject, recipients: $0.recipients, failed: $0.failed)
        }, next: next)
    }
}

/// Черновик для повторного открытия в исходном ящике.
struct WorkspaceSavedDraft: Identifiable, Sendable {
    let id: String
    let form: WorkspaceMailForm
}

/// Страница серверных черновиков.
struct WorkspaceDraftPage: Sendable {
    let rows: [WorkspaceSavedDraft]
    let next: (@Sendable () async throws -> WorkspaceDraftPage)?
}
