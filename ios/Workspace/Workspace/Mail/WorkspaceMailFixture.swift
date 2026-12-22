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

    /// Даёт две страницы и открывает письма без профиля и сетевых запросов.
    static func source(scopeID: WorkspaceSignedInScope.ID) -> WorkspaceMailSource {
        let now = Date()
        let design = row(
            id: "design",
            subject: "Design review",
            from: "alex@example.invalid",
            date: now,
            isRead: false,
            body: "Hi! I’ve attached the agenda for the design review.\n\nLet’s cover the inbox and message reader."
        )
        let notes = row(
            id: "notes",
            subject: "Workshop notes",
            from: "maria@example.invalid",
            date: now.addingTimeInterval(-86_400),
            isRead: true,
            body: "Thanks for joining! Here are the notes from the workshop."
        )
        let fixture = WorkspaceMailComposeFixture()
        return WorkspaceMailSource(scopeID: scopeID, loadInbox: {
            .page(WorkspaceMailPage(rows: [design]) {
                WorkspaceMailPage(rows: [notes], next: nil)
            })
        }, compose: fixture.source)
    }

    /// Отправитель и содержимое принадлежат вымышленным данным.
    private static func row(
        id: String, subject: String, from: String, date: Date, isRead: Bool, body: String
    ) -> WorkspaceMailRow {
        WorkspaceMailRow(
            id: id,
            from: from,
            subject: subject,
            preview: body,
            date: date,
            isRead: isRead,
            loadDetail: {
                WorkspaceMailDetail(
                    from: from,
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
                    }
                )
            }
        )
    }
}

/// Открывает экран почты в штатной оболочке с данными, изолированными от рабочего профиля.
struct WorkspaceMailFixtureScreen: View {
    @State private var retry = WorkspaceMailFixtureRetry()

    var body: some View {
        let scope = WorkspaceMailFixture.scope
        WorkspaceSignedInContent(
            scope: scope,
            chatSource: .fixture(scopeID: scope.id),
            historySource: { .fixture(route: $0) },
            mailSource: source,
            sections: [.mail, .profile]
        )
    }

    private var source: WorkspaceMailSource {
        let scopeID = WorkspaceMailFixture.scopeID
        let populated = WorkspaceMailFixture.source(scopeID: scopeID)
        let arguments = ProcessInfo.processInfo.arguments
        if arguments.contains("--mail-fixture-empty") {
            return .init(scopeID: scopeID) { .page(.init(rows: [], next: nil)) }
        }
        if arguments.contains("--mail-fixture-unconfigured") {
            return .init(scopeID: scopeID) { .unconfigured }
        }
        if arguments.contains("--mail-fixture-denied") {
            return .init(scopeID: scopeID) { throw WorkspaceMailSourceError.denied }
        }
        if arguments.contains("--mail-fixture-retry") {
            let retry = self.retry
            return .init(scopeID: scopeID) {
                try await retry.failFirstAttempt()
                return try await populated.loadInbox()
            }
        }
        return populated
    }
}

private actor WorkspaceMailFixtureRetry {
    private var hasAttempted = false

    func failFirstAttempt() throws {
        guard !hasAttempted else { return }
        hasAttempted = true
        throw WorkspaceMailSourceError.unavailable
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
    private var saved: [String: [String: WorkspaceMailForm]] = [:]

    nonisolated var source: WorkspaceMailComposeSource {
        WorkspaceMailComposeSource(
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
            drafts: { mailbox in await self.drafts(mailbox) },
            pending: { _, _ in false }
        )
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
