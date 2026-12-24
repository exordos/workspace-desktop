import Foundation

/// Поля черновика и ссылки на файлы из Core.
struct WorkspaceMailComposeFields: Equatable, Sendable {
    var form = WorkspaceMailForm()
    var attachmentUrns: [String] = []
    var replyToId: String? = nil
    var revision: String? = nil

    /// Передаёт редакцию через UniFFI.
    var native: MobileMailComposeFields {
        MobileMailComposeFields(text: form.native, attachmentUrns: attachmentUrns, replyToId: replyToId, revision: revision)
    }

    /// Читает редакцию из Core.
    init(_ fields: MobileMailComposeFields) {
        form = WorkspaceMailForm(fields.text)
        attachmentUrns = fields.attachmentUrns
        replyToId = fields.replyToId
        revision = fields.revision
    }

    init() {}
}

/// Сохранённая редакция с исходным ящиком.
struct WorkspaceMailComposeDraft: Sendable {
    let id: String
    let mailbox: String
    let fields: WorkspaceMailComposeFields
}

/// Команды композера одного сеанса.
struct WorkspaceMailComposerSource: Sendable {
    let load: @Sendable (String, String) async throws -> WorkspaceMailComposeDraft
    let reply: @Sendable (MobileMailMessageRef, String, MobileMailReplyMode) async throws -> WorkspaceMailComposeFields
    let upload: @Sendable (String, String, Data) async throws -> String
    let save: @Sendable (String, String, WorkspaceMailComposeFields, WorkspaceMailComposeFields?) async throws -> WorkspaceMailComposeDraft
    let send: @Sendable (String, String, WorkspaceMailComposeFields) async throws -> Void
    let delete: @Sendable (String, String, WorkspaceMailComposeFields) async throws -> Void

    /// Подключает операции к владельцу и поколению текущего сеанса.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        Self(
            load: { mailbox, id in
                let draft = try await auth.loadMailDraft(owner: owner, generation: generation, mailbox: mailbox, id: id)
                return .init(id: draft.id, mailbox: draft.mailbox, fields: .init(draft.fields))
            },
            reply: { message, mailbox, mode in
                .init(try await auth.replyMailFields(owner: owner, generation: generation, message: message, mailbox: mailbox, mode: mode))
            },
            upload: { mailbox, name, bytes in
                try await auth.uploadMailAttachment(owner: owner, generation: generation, mailbox: mailbox, name: name, bytes: bytes)
            },
            save: { mailbox, id, fields, expected in
                let draft = try await auth.saveMailComposeDraft(owner: owner, generation: generation, mailbox: mailbox,
                    id: id, fields: fields.native, expected: expected?.native)
                return .init(id: draft.id, mailbox: draft.mailbox, fields: .init(draft.fields))
            },
            send: { mailbox, id, fields in
                try await auth.sendMailComposeDraft(owner: owner, generation: generation, mailbox: mailbox, id: id, fields: fields.native)
            },
            delete: { mailbox, id, expected in
                try await auth.deleteMailDraft(owner: owner, generation: generation, mailbox: mailbox, id: id, expected: expected.native)
            }
        )
    }

    #if DEBUG
    /// Подключает форму к памяти тестового ящика.
    static func fixture(base: WorkspaceMailComposeSource) -> Self {
        Self(
            load: { mailbox, id in
                var page = try await base.drafts(mailbox)
                while true {
                    if let draft = page.rows.first(where: { $0.id == id }) {
                        var fields = WorkspaceMailComposeFields()
                        fields.form = draft.form
                        return .init(id: id, mailbox: mailbox, fields: fields)
                    }
                    guard let next = page.next else { throw WorkspaceMailSourceError.notFound }
                    page = try await next()
                }
            },
            reply: { _, _, mode in
                var fields = WorkspaceMailComposeFields()
                fields.form.subject = mode == .Forward ? "Fwd: Design review" : "Re: Design review"
                if mode != .Forward { fields.form.to = ["alex@example.invalid"] }
                fields.form.body = "\n\nHi! Here is the agenda for the design review."
                return fields
            },
            upload: { _, name, _ in "fixture:\(name)" },
            save: { mailbox, id, fields, expected in
                try await base.save(mailbox, id, fields.form, expected?.form)
                return .init(id: id, mailbox: mailbox, fields: fields)
            },
            send: { mailbox, id, fields in try await base.send(mailbox, id, fields.form) },
            delete: { mailbox, id, fields in try await base.send(mailbox, id, fields.form) }
        )
    }
    #endif
}
