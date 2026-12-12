#if DEBUG
import SwiftUI

/// Проверяет папки, тему и общую историю через штатные вкладки и стек.
struct WorkspaceFolderChannelFixture: View {
    var state: WorkspaceFolderChannelSnapshot.Status = .ready
    @State private var topicLinks = WorkspaceTopicLinkInbox()
    static let usesTopicLinkFixture = ProcessInfo.processInfo.arguments.contains("--topic-link-fixture")
        || UserDefaults.standard.bool(forKey: "WorkspaceTopicLinkFixture")

    var body: some View {
        let scope = WorkspaceSignedInScope(
            context: .init(
                accountId: "preview",
                organizationId: "preview",
                server: "https://preview.example",
                projectId: "preview",
                userId: "preview"
            ),
            generation: 1,
            projectName: "Design"
        )
        WorkspaceSignedInContent(
            scope: scope,
            chatSource: .fixture(scopeID: scope.id),
            historySource: { .fixture(route: $0) },
            folderSource: .fixture(scopeID: scope.id, state: state),
            sections: Self.usesTopicLinkFixture ? [.project, .messenger] : [.messenger, .project],
            topicLinkID: topicLinks.requestID(for: scope.id),
            takeTopicLink: { id, folders in
                topicLinks.take(id, scopeID: scope.id, folders: folders, resolve: fixtureTopic)
            }
        )
        .onOpenURL { url in
            guard Self.usesTopicLinkFixture else { return }
            topicLinks.receive(url, in: .scoped(scope.id))
        }
    }

    /// В режиме проверки принимает известные URL фикстуры без рабочего профиля.
    private func fixtureTopic(_ url: URL) -> MobileWorkspaceTopicLink? {
        let base = "ew://open/org/preview/project/preview/stream/"
        let stream = "33AF02D2-41D3-4CEF-828A-E7E79E98B0AA"
        let topics = ["C223D7D1-A606-4B40-A2B5-E69EDEC1FC7B", "B65FB405-63BF-44B6-AC40-60E326360907"]
        guard let topic = topics.first(where: { url.absoluteString == "\(base)\(stream)/topic/\($0)" })
        else { return nil }
        return .init(streamId: stream, topicId: topic)
    }
}

private extension WorkspaceFolderChannelSource {
    /// Публикует упорядоченные папки и темы без открытия рабочего профиля.
    static func fixture(
        scopeID: WorkspaceSignedInScope.ID,
        state: WorkspaceFolderChannelSnapshot.Status
    ) -> Self {
        let channel = WorkspaceFolderChannelChannel(
            id: UUID(uuidString: "33AF02D2-41D3-4CEF-828A-E7E79E98B0AA")!,
            title: "Workspace",
            preview: "The build is ready for review.",
            lastMessageAt: .now,
            unreadCount: 7,
            topics: [
                .init(
                    id: UUID(uuidString: "C223D7D1-A606-4B40-A2B5-E69EDEC1FC7B")!,
                    title: "Release",
                    preview: "It’s ready for review.",
                    lastMessageAt: .now,
                    unreadCount: 7,
                    author: String(localized: "You"),
                    color: 0xFF8438
                ),
                .init(
                    id: UUID(uuidString: "B65FB405-63BF-44B6-AC40-60E326360907")!,
                    title: "Design",
                    preview: "Let’s meet after the demo.",
                    lastMessageAt: nil,
                    unreadCount: 0,
                    author: "Alex Morgan",
                    color: 0x7786F6
                ),
            ],
            author: "Alex Morgan"
        )
        let secondChannel = WorkspaceFolderChannelChannel(
            id: UUID(uuidString: "DF62E04B-95E0-4A60-B60E-7DB4DAAD34A6")!,
            title: "Engineering",
            preview: "The next milestone is ready.",
            lastMessageAt: .now,
            unreadCount: 2,
            topics: [
                .init(
                    id: UUID(uuidString: "87F72E98-7B7B-4727-B57B-FCFC7AC1036E")!,
                    title: "Milestone",
                    preview: "The next milestone is ready.",
                    lastMessageAt: .now,
                    unreadCount: 2
                ),
            ]
        )
        let chat = WorkspaceChatListRow(id: "fixture-1", title: "Alex Morgan", preview: nil, lastMessageAt: nil)
        let snapshot = WorkspaceFolderChannelSnapshot(
            scopeID: scopeID,
            status: state,
            folders: state == .ready ? [
                .init(id: .allChats, title: "All chats", unreadCount: 7, rows: [.chat(chat, unreadCount: nil), .channel(channel), .channel(secondChannel)]),
                .init(
                    id: .folder(UUID(uuidString: "D7FD44AE-934C-45FB-8D4F-5122CE5F5E94")!),
                    title: "Projects",
                    unreadCount: 7,
                    rows: [.channel(channel)]
                ),
                .init(
                    id: .folder(UUID(uuidString: "D63BE2B5-14FB-4250-B02D-41DA32777BD7")!),
                    title: "Later",
                    unreadCount: 0,
                    rows: []
                ),
            ] : nil
        )

        return Self(
            subscribe: {
                let feed = AsyncStream<WorkspaceFolderChannelSnapshot>.makeStream()
                feed.continuation.yield(snapshot)
                return .init(
                    next: {
                        var iterator = feed.stream.makeAsyncIterator()
                        return await iterator.next()
                    },
                    close: { feed.continuation.finish() }
                )
            },
            retry: {}
        )

    }
}

#Preview("Folders and topics · Dark") {
    WorkspaceFolderChannelFixture().preferredColorScheme(.dark)
}

#Preview("Folders and topics · Light") {
    WorkspaceFolderChannelFixture()
}

#Preview("Folders and topics · Failed") {
    WorkspaceFolderChannelFixture(state: .failed)
}
#endif
