#if DEBUG
import Foundation
import SwiftUI

/// Изолированный ящик для Preview и запуска без рабочего профиля.
enum WorkspaceMailFixture {
    static let scope = WorkspaceSignedInScope(context: OwnerContext(
        accountId: "mail-fixture-account",
        organizationId: "mail-fixture-organization",
        server: "https://workspace.example.invalid",
        projectId: "mail-fixture-project",
        userId: "mail-fixture-user"
    ), generation: 1, projectName: "Design workshop")
    static let scopeID = scope.id

    static let inbox = MobileMailFolder(id: "inbox", mailbox: "first", name: "Inbox", kind: .inbox, unreadCount: 3)
    static let trash = MobileMailFolder(id: "trash", mailbox: "first", name: "Trash", kind: .trash, unreadCount: 0)
    static let mailbox = MobileMailbox(id: "first", address: "exordos.general@example.invalid", status: .active, disabled: false)

    static func source(scopeID: WorkspaceSignedInScope.ID) -> WorkspaceMailSource {
        let now = Date()
        let samples = [
            row(id: "design", subject: "Design review", from: "Alex Smirnov", date: now, isRead: false,
                body: "Hi! I’ve attached the agenda for the design review."),
            row(id: "workshop", subject: "Workshop notes", from: "Maria Lee", date: now, isRead: true,
                body: "Thanks for joining! Here are the notes from the workshop."),
            row(id: "notes", subject: "Design team", from: "Alex Smirnov", date: now.addingTimeInterval(-86_400), isRead: true,
                body: "Please review the changes before tomorrow’s meeting."),
            row(id: "calendar", subject: "Calendar release", from: "Dana Park", date: now.addingTimeInterval(-86_400),
                isRead: false, body: "The release notes are ready to review."),
            row(id: "demo", subject: "Workspace demo", from: "Alex Smirnov", date: now.addingTimeInterval(-86_400),
                isRead: false, body: "Hi! The recording and slides are ready."),
            row(id: "followup", subject: "Workshop follow-up", from: "Maria Lee", date: now.addingTimeInterval(-172_800),
                isRead: true, body: "I’ll send the updated notes next week.")
        ]
        let fixture = WorkspaceMailFixtureStore(samples: samples, arguments: ProcessInfo.processInfo.arguments)
        let compose = WorkspaceMailComposeFixture()
        return WorkspaceMailSource(
            scopeID: scopeID,
            catalog: { try await fixture.catalog() },
            page: { await fixture.page($0, $1) },
            createFolder: { await fixture.create($0, name: $1) },
            connect: { await fixture.connect($0) },
            compose: compose.source
        )
    }

    /// Отправитель и содержимое принадлежат вымышленным данным.
    private static func row(
        id: String, subject: String, from: String, date: Date, isRead: Bool, body: String
    ) -> WorkspaceMailRow {
        WorkspaceMailRow(
            id: id,
            from: from,
            mailboxID: "first",
            folderID: "inbox",
            subject: subject,
            preview: body,
            date: date,
            isRead: isRead,
            loadDetail: {
                WorkspaceMailDetail(
                    from: from,
                    fromAddress: "alex@example.invalid",
                    subject: subject,
                    date: date,
                    to: ["reader@example.invalid"],
                    cc: [],
                    body: body,
                    safeHTML: id == "design" ? """
                    <!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:"><meta name="viewport" content="width=device-width, initial-scale=1"></head>
                    <body><h2>Design review</h2><p>Hi! Here is the <strong>agenda</strong>.</p>
                    <blockquote>Let’s cover the inbox and message reader.</blockquote>
                    <img src="workspace-image:0"><img src="workspace-image:1"></body></html>
                    """ : nil,
                    imageRefs: id == "design" ? [
                        WorkspaceMailImageReference(index: 0, remoteURL: nil, inlinePng: {
                            Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAPAAAABkCAIAAAA3wCqQAAABeElEQVR42u3bMQ0AIRBFQcQgBwdIAwF4OQEnARsIIISKBib5Al42026IuZhds+AEBrQZ0GZAmwFtQJsBbQa0GdBmQBvQZkCbAW0GtBnQBrQZ0GZAmwFtBrQBbQa0GdBmQJvNoFP9Dq39/dA0a14NaM1AO7RmoOHQDDQcmoHWDLRDawbaoTUDDYdmoOHQDLRmoB1aM9AOrRloODQDDYfmLWjn0HxTM9CagXZozUDDoRloODQDrRloh9YMtENrBhoOzUDDoRlozUA7tGagHVoz0HBoBhoOzUBrBtqhNQPt0JqBhkMz0HBoXoN2Ds2+vh1aM9BwaAYaDs1AawbaoTUD7dCagYZDM9BwaAZaM9AOrRloh9YMNByagYZDM9CagXZozUA7tGag4dAMtGbNQGt+A7RzaPb17dCagYZDM9BwaAZaM9AOrRloh9YMNByagYZDM9CagXZozUA7tGag4dAMNByagdYMtENrBtqhNQMNh2agNWsGWvMTzQO24+owKysaeAAAAABJRU5ErkJggg==")
                        }),
                        WorkspaceMailImageReference(index: 1, remoteURL: "https://images.example.invalid/preview.png", inlinePng: nil)
                    ] : [],
                    loadRemoteImage: { _ in
                        Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAPAAAABkCAIAAAA3wCqQAAABc0lEQVR42u3SQQ0AIBDEQARhgC+u+BDkIQMZPBGAgEsuk6yBbltWq2ZpVlxggjYTtJmgzQRtgjYTtJmgzQRtJmgTtJmgzQRtJmgzQZugzQRtJmgzQZsJ2gRtJmgzQZsJ2uwP+u4RsjN7yPDm5hU0XkETjFfQBOMVNMF4BU2woAnGK2iC8QqaYLyCJhivoAkWNMF4BU0wXkETjFfQBOMVtKAFTTBeQROMV9AE4xU0wXgFLWhBE4xX0ATjFTTBeAVNMF5BC1rQBOMVNMF4BU0wXkETjFfQeAVNMF5BE4xX0ATjFTTBeAWNV9AE4xU0wXgFTTBeQRMsaILxCppgvIImGK+gCcYraIIFTTBeQROMV9AE4xU0wXgFTbCgCcYraILxCppgvIImGK+gBS1ogvEKmmC8giYYr6AJxitoQQuaYLyCJhivoAnGK2iC8Qoar6AJxitogvEKmmC8giYYr6DxCppgvIImGK+gCcYraILxChpvLt4H1xpFPTQV0wsAAAAASUVORK5CYII=")
                    },
                    attachments: id == "design" ? [
                        WorkspaceMailAttachment(id: "agenda", name: "Agenda.txt", sizeBytes: 32) {
                            Data("Agenda for the Workspace review".utf8)
                        }
                    ] : []
                )
            }
        )
    }
}

/// Изолированное состояние каталогов и писем для тестового запуска.
private actor WorkspaceMailFixtureStore {
    private struct Entry {
        let sample: WorkspaceMailRow
        var folder = "inbox"
        var read: Bool
        var starred = false
    }

    private var folders: [MobileMailFolder]
    private var mailboxes: [MobileMailbox]
    private var entries: [Entry]
    private let arguments: [String]
    private var attempted = false

    init(samples: [WorkspaceMailRow], arguments: [String]) {
        self.arguments = arguments
        let absent = arguments.contains("--mail-fixture-unconfigured")
        mailboxes = absent ? [] : [
            WorkspaceMailFixture.mailbox,
            MobileMailbox(id: "second", address: "second@example.invalid", status: .active, disabled: false),
            MobileMailbox(id: "third", address: "third@example.invalid", status: .active, disabled: false)
        ]
        folders = absent ? [] : [
            WorkspaceMailFixture.inbox,
            MobileMailFolder(id: "sent", mailbox: "first", name: "Sent", kind: .sent, unreadCount: 0),
            MobileMailFolder(id: "drafts", mailbox: "first", name: "Drafts", kind: .drafts, unreadCount: 1),
            MobileMailFolder(id: "archive", mailbox: "first", name: "Archive", kind: .archive, unreadCount: 0),
            MobileMailFolder(id: "spam", mailbox: "first", name: "Spam", kind: .spam, unreadCount: 0),
            WorkspaceMailFixture.trash,
            MobileMailFolder(id: "second-inbox", mailbox: "second", name: "Inbox", kind: .inbox, unreadCount: 0),
            MobileMailFolder(id: "third-inbox", mailbox: "third", name: "Inbox", kind: .inbox, unreadCount: 0)
        ]
        entries = absent || arguments.contains("--mail-fixture-empty") ? []
            : samples.map { Entry(sample: $0, read: $0.isRead) }
    }

    func catalog() throws -> MobileMailCatalog {
        if arguments.contains("--mail-fixture-denied") { throw WorkspaceMailSourceError.denied }
        if arguments.contains("--mail-fixture-retry"), !attempted {
            attempted = true
            throw WorkspaceMailSourceError.unavailable
        }
        let currentFolders = folders.map { folder in
            let count = entries.count { $0.folder == folder.id && !$0.read }
            return MobileMailFolder(id: folder.id, mailbox: folder.mailbox, name: folder.name,
                                    kind: folder.kind, unreadCount: count > 0 ? UInt64(count) : folder.unreadCount)
        }
        return MobileMailCatalog(mailboxes: mailboxes, folders: currentFolders, initialFolder: currentFolders.first?.id)
    }

    func page(_ destination: WorkspaceMailDestination, _ filter: MobileMailFilter) -> WorkspaceMailPage {
        let rows = entries.filter { entry in
            switch destination {
            case let .folder(id): entry.folder == id && (filter != .unread || !entry.read)
            case let .starred(id): entry.sample.mailboxID == id && entry.starred
            default: false
            }
        }.map { entry in
            let sample = entry.sample
            return WorkspaceMailRow(
                id: sample.id, from: sample.from, mailboxID: sample.mailboxID, folderID: entry.folder,
                subject: sample.subject, preview: sample.preview, date: sample.date, isRead: entry.read,
                isStarred: entry.starred, message: MobileMailMessageRef(noHandle: .init()),
                loadDetail: sample.loadDetail,
                change: { try await self.change(sample.id, $0, $1) },
                delete: { await self.delete(sample.id) }
            )
        }
        if rows.count > 5 {
            return WorkspaceMailPage(rows: Array(rows.prefix(5)), next: {
                WorkspaceMailPage(rows: Array(rows.dropFirst(5)), next: nil)
            })
        }
        return WorkspaceMailPage(rows: rows, next: nil)
    }

    func create(_ mailbox: String, name: String) {
        folders.append(MobileMailFolder(id: UUID().uuidString, mailbox: mailbox, name: name,
                                       kind: .custom, unreadCount: 0))
    }

    func connect(_ connection: MobileMailboxConnection) {
        mailboxes.append(MobileMailbox(id: connection.id, address: connection.email, status: .active, disabled: false))
        folders.append(MobileMailFolder(id: UUID().uuidString, mailbox: connection.id, name: "Inbox",
                                       kind: .inbox, unreadCount: 0))
    }

    private func change(_ id: String, _ action: MobileMailAction, _ destination: String?) throws {
        guard let index = entries.firstIndex(where: { $0.sample.id == id }) else {
            throw WorkspaceMailSourceError.notFound
        }
        switch action {
        case .read: entries[index].read = true
        case .unread: entries[index].read = false
        case .star: entries[index].starred = true
        case .unstar: entries[index].starred = false
        case .move:
            if let destination { entries[index].folder = destination }
        case .trash: entries[index].folder = "trash"
        case .restore: entries[index].folder = "inbox"
        }
    }

    private func delete(_ id: String) {
        entries.removeAll { $0.sample.id == id && $0.folder == "trash" }
    }
}

/// Открывает штатную вкладку с данными, изолированными от рабочего профиля.
struct WorkspaceMailFixtureScreen: View {
    @State private var source = WorkspaceMailFixture.source(scopeID: WorkspaceMailFixture.scopeID)

    var body: some View {
        let scope = WorkspaceMailFixture.scope
        WorkspaceSignedInContent(
            scope: scope,
            chatSource: .fixture(scopeID: scope.id),
            historySource: { .fixture(route: $0) },
            mailSource: source,
            sections: [.mail, .messenger, .calendar, .profile]
        )
    }
}

#Preview("Inbox") {
    let scopeID = WorkspaceMailFixture.scopeID
    NavigationStack {
        WorkspaceMailScreen(scopeID: scopeID, source: WorkspaceMailFixture.source(scopeID: scopeID))
    }
}
#endif

#if DEBUG
/// Изолированное состояние формы почты для симулятора.
private actor WorkspaceMailComposeFixture {
    private var saved: [String: [String: WorkspaceMailForm]] = [
        "first": ["draft": WorkspaceMailForm(MobileMailFields(
            to: ["team@example.invalid"], cc: [], bcc: [], subject: "Design review", body: "See you tomorrow."
        ))]
    ]

    nonisolated var source: WorkspaceMailComposeSource {
        var base = WorkspaceMailComposeSource(
            senders: {
                [WorkspaceMailSender(id: "first", address: "first@example.invalid"),
                 WorkspaceMailSender(id: "second", address: "second@example.invalid")]
            },
            save: { mailbox, id, form, _ in await self.save(mailbox, id, form) },
            send: { mailbox, id, _ in await self.remove(mailbox, id) },
            outgoing: { mailbox in
                let rows = mailbox == "first" ? [
                    WorkspaceOutgoingRow(id: "failed", subject: "Review", recipients: ["team@example.invalid"], failed: true)
                ] : []
                return WorkspaceOutgoingPage(rows: rows, next: nil)
            },
            copy: { _, _ in
                var form = WorkspaceMailForm()
                form.to = ["team@example.invalid"]
                form.subject = "Review"
                form.body = "Meeting notes"
                return form
            },
            drafts: { mailbox in await self.drafts(mailbox) }
        )
        base.composer = .fixture(base: base)
        return base
    }

    /// Сохраняет редакцию только в памяти выбранного ящика.
    private func save(_ mailbox: String, _ id: String, _ form: WorkspaceMailForm) {
        saved[mailbox, default: [:]][id] = form
    }

    /// Удаляет отправленную фикстуру из черновиков.
    private func remove(_ mailbox: String, _ id: String) {
        saved[mailbox]?[id] = nil
    }

    /// Возвращает черновики выбранного ящика.
    private func drafts(_ mailbox: String) -> WorkspaceDraftPage {
        WorkspaceDraftPage(rows: (saved[mailbox] ?? [:]).map {
            WorkspaceSavedDraft(id: $0.key, form: $0.value)
        }, next: nil)
    }
}
#endif
