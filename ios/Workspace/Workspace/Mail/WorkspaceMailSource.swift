import Foundation

/// Команды списка и чтения привязаны к одному владельцу и поколению.
struct WorkspaceMailSource: Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let catalog: @Sendable () async throws -> MobileMailCatalog
    let page: @Sendable (WorkspaceMailDestination, MobileMailFilter) async throws -> WorkspaceMailPage
    var createFolder: (@Sendable (String, String) async throws -> Void)?
    var connect: (@Sendable (MobileMailboxConnection) async throws -> Void)?
    var compose: WorkspaceMailComposeSource?
    var subscribe: (@Sendable () throws -> MobileMailSubscription)?
}

enum WorkspaceMailDestination: Equatable, Sendable {
    case folder(String)
    case starred(String)
    case drafts(String)
    case outbox(String)

    var id: String {
        switch self {
        case let .folder(id), let .starred(id), let .drafts(id), let .outbox(id): id
        }
    }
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
    var mailboxID: String? = nil
    var folderID: String? = nil
    let subject: String?
    let preview: String?
    let date: Date?
    var isRead: Bool
    var isStarred = false
    var message: MobileMailMessageRef?
    let loadDetail: @Sendable () async throws -> WorkspaceMailDetail
    var change: (@Sendable (MobileMailAction, String?) async throws -> Void)?
    var delete: (@Sendable () async throws -> Void)?
}

/// Подготовленное Core содержимое письма и подтверждённые ссылки на его ресурсы.
struct WorkspaceMailDetail: Sendable {
    let from: String
    var fromAddress: String? = nil
    let subject: String?
    let date: Date?
    let to: [String]
    let cc: [String]
    let body: String?
    var safeHTML: String? = nil
    var imageRefs: [WorkspaceMailImageReference] = []
    var loadRemoteImage: (@Sendable (String) async -> Data?)? = nil
    var attachments: [WorkspaceMailAttachment] = []
}

struct WorkspaceMailAttachment: Identifiable, Sendable {
    let id: String
    let name: String
    let sizeBytes: UInt64?
    var available = true
    let download: @Sendable () async throws -> Data
}

/// Ссылка на картинку из очищенного документа письма.
struct WorkspaceMailImageReference: Sendable {
    let index: UInt32
    let remoteURL: String?
    let inlinePng: (@Sendable () async -> Data?)?
}

/// UI различает отказ в доступе, временный сбой и запись с неизвестным результатом.
enum WorkspaceMailSourceError: Error, Equatable {
    case denied
    case staleSession
    case notFound
    case unavailable
    case uncertain
}

extension WorkspaceMailSource {
    /// Привязывает операции к подтверждённому владельцу и поколению из оболочки.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        let reader = WorkspaceLiveMailReader(auth: auth, owner: owner, generation: generation)
        let scopeID = WorkspaceSignedInScope(context: owner, generation: generation, projectName: nil).id
        return Self(
            scopeID: scopeID,
            catalog: {
                try await mappedMailCall { try await auth.mailCatalog(owner: owner, generation: generation) }
            },
            page: { try await reader.loadPage($0, $1) },
            createFolder: { mailbox, name in
                try await mappedMailCall {
                    try await auth.createMailFolder(owner: owner, generation: generation, mailbox: mailbox, name: name)
                }
            },
            connect: { connection in
                try await mappedMailCall {
                    try await auth.connectMailMailbox(owner: owner, generation: generation, connection: connection)
                }
            },
            compose: .live(auth: auth, owner: owner, generation: generation),
            subscribe: { try auth.subscribeMail(owner: owner, generation: generation) }
        )
    }
}

/// Держит ссылки ядра в замыканиях, доступных только из исходного списка.
private struct WorkspaceLiveMailReader: Sendable {
    let auth: MobileAuth
    let owner: OwnerContext
    let generation: UInt64

    func loadPage(_ destination: WorkspaceMailDestination, _ filter: MobileMailFilter) async throws -> WorkspaceMailPage {
        try await mappedMailCall {
            switch destination {
            case let .folder(id):
                return mapPage(try await auth.loadMailFolder(owner: owner, generation: generation, folder: id, filter: filter))
            case let .starred(id):
                return mapPage(try await auth.loadMailMailbox(owner: owner, generation: generation, mailbox: id, filter: .starred))
            case .drafts, .outbox:
                throw WorkspaceMailSourceError.unavailable
            }
        }
    }

    private func loadMore(_ cursor: MobileMailCursor) async throws -> WorkspaceMailPage {
        try await mappedMailCall {
            mapPage(try await auth.loadMoreMail(owner: owner, generation: generation, cursor: cursor))
        }
    }

    private func loadDetail(_ message: MobileMailMessageRef) async throws -> WorkspaceMailDetail {
        try await mappedMailCall {
            let item = try await auth.loadMailMessage(owner: owner, generation: generation, message: message)
            return WorkspaceMailDetail(
                from: mailSender(item.row),
                fromAddress: item.row.fromAddress,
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
                },
                attachments: item.attachments.map { attachment in
                    WorkspaceMailAttachment(id: attachment.urn, name: attachment.name, sizeBytes: attachment.sizeBytes,
                                            available: attachment.available) {
                        try await mappedMailCall {
                            Data(try await auth.downloadMailAttachment(
                                owner: owner, generation: generation, message: message, urn: attachment.urn
                            ))
                        }
                    }
                }
            )
        }
    }

    /// Привязывает продолжение, чтение и запись к ссылке Core.
    private func mapPage(_ page: MobileMailPage) -> WorkspaceMailPage {
        let next: (@Sendable () async throws -> WorkspaceMailPage)?
        if let cursor = page.next {
            next = { try await loadMore(cursor) }
        } else {
            next = nil
        }

        let rows = page.rows.map { row in
            let message = row.message
            return WorkspaceMailRow(
                id: row.id,
                from: mailSender(row),
                mailboxID: row.mailboxId,
                folderID: row.folderId,
                subject: row.subject,
                preview: row.preview,
                date: mailDate(row),
                isRead: row.read,
                isStarred: row.starred,
                message: message,
                loadDetail: { try await loadDetail(message) },
                change: { action, destination in
                    try await mappedMailCall {
                        try await auth.changeMailMessage(
                            owner: owner, generation: generation, message: message, action: action, destination: destination
                        )
                    }
                },
                delete: {
                    try await mappedMailCall {
                        try await auth.deleteTrashedMailMessage(owner: owner, generation: generation, message: message)
                    }
                }
            )
        }
        return WorkspaceMailPage(rows: rows, next: next)
    }

    private func mailSender(_ row: MobileMailRow) -> String {
        row.fromAddress
    }

    /// Использует время отправки, если оно доступно, иначе дату записи.
    private func mailDate(_ row: MobileMailRow) -> Date? {
        row.sentAt.flatMap(workspaceMessengerDate) ?? workspaceMessengerDate(row.createdAt)
    }
}

/// UI получает только известный класс ошибки без деталей транспорта.
private func mappedMailCall<Value>(_ operation: () async throws -> Value) async throws -> Value {
    do {
        return try await operation()
    } catch let error as MobileMailError {
        switch error {
        case .Denied: throw WorkspaceMailSourceError.denied
        case .StaleSession: throw WorkspaceMailSourceError.staleSession
        case .NotFound: throw WorkspaceMailSourceError.notFound
        case .Uncertain: throw WorkspaceMailSourceError.uncertain
        case .Unavailable, .Conflict, .Unsupported: throw WorkspaceMailSourceError.unavailable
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
    var composer: WorkspaceMailComposerSource? = nil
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
            composer: .live(auth: auth, owner: owner, generation: generation)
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
        let page = try await auth.mailComposeDrafts(owner: owner, generation: generation, mailbox: mailbox, cursor: cursor)
        let next: (@Sendable () async throws -> WorkspaceDraftPage)?
        if let cursor = page.next {
            next = { try await drafts(mailbox, cursor: cursor) }
        } else {
            next = nil
        }
        return WorkspaceDraftPage(rows: page.rows.map {
            WorkspaceSavedDraft(id: $0.id, form: WorkspaceMailForm($0.fields.text))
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
