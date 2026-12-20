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
        return WorkspaceMailSource(scopeID: scopeID) {
            .page(WorkspaceMailPage(rows: [design]) {
                WorkspaceMailPage(rows: [notes], next: nil)
            })
        }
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
                    body: body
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
            sections: [.mail, .project]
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
