#if DEBUG
import SwiftUI

/// Проверяет папки, тему и общую историю через штатные вкладки и стек.
struct WorkspaceFolderChannelFixture: View {
    var state: WorkspaceFolderChannelSnapshot.Status = .ready
    @State private var topicLinks = WorkspaceTopicLinkInbox()
    @State private var channelDetails = FixtureChannelDetails()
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
            sections: Self.usesTopicLinkFixture ? [.profile, .messenger] : [.messenger, .profile],
            topicLinkID: topicLinks.requestID(for: scope.id),
            takeTopicLink: { id, folders in
                topicLinks.take(id, scopeID: scope.id, folders: folders, resolve: fixtureTopic)
            }
        )
        .environment(\.workspaceAvatarSource, .fixture(scopeID: scope.id))
        .environment(\.workspaceDirectChatSource, channelDetails.source(scopeID: scope.id))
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

/// Хранит изменения сведений канала в памяти для проверки переходов.
private actor FixtureChannelDetails {
    private var mode = MobileChannelNotificationMode.allMessages
    private var members = [
        MobileChannelMember(bindingId: "self", name: "Alex Morgan", role: "Owner", isSelf: true, canRemove: false),
        MobileChannelMember(bindingId: "member", name: "Sam Taylor", role: "Member", isSelf: false, canRemove: true)
    ]

    /// Создаёт источник без сетевых запросов для штатного экрана темы.
    nonisolated func source(scopeID: WorkspaceSignedInScope.ID) -> WorkspaceDirectChatSource {
        .init(
            scopeID: scopeID, load: {
                [.init(id: "invite", name: "Jamie Lee", email: nil)]
            }, open: { _ in "" },
            addChannelMember: { _, id in await self.add(id) },
            channelDetails: { _ in await self.details() },
            setChannelNotifications: { _, mode in await self.set(mode) },
            removeChannelMember: { _, id in await self.remove(id) },
            history: { .fixture(route: $0) }
        )
    }

    /// Возвращает текущий снимок для повторного открытия экрана.
    private func details() -> MobileChannelDetails {
        .init(name: "Workspace", description: "Design and development", notificationMode: mode,
              canAddMembers: true, members: members)
    }

    /// Сохраняет выбранный режим между открытиями.
    private func set(_ mode: MobileChannelNotificationMode) { self.mode = mode }

    /// Добавляет выбранного сотрудника в снимок фикстуры.
    private func add(_ id: String) {
        guard !members.contains(where: { $0.bindingId == id }) else { return }
        members.append(.init(bindingId: id, name: "Jamie Lee", role: "Member", isSelf: false, canRemove: true))
    }

    /// Удаляет выбранного участника из фикстуры.
    private func remove(_ id: String) { members.removeAll { $0.bindingId == id } }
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
                    author: workspaceLocalized("You"),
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
        var chat = WorkspaceChatListRow(id: "fixture-1", title: "Alex Morgan", preview: nil, lastMessageAt: nil)
        chat.peerID = "00000000-0000-0000-0000-000000000001"
        var withoutPhoto = WorkspaceChatListRow(id: "fixture-2", title: "Sam Taylor", preview: nil, lastMessageAt: nil)
        withoutPhoto.peerID = "00000000-0000-0000-0000-000000000002"
        let snapshot = WorkspaceFolderChannelSnapshot(
            scopeID: scopeID,
            status: state,
            folders: state == .ready ? [
                .init(id: .allChats, title: "All chats", unreadCount: 7, rows: [.chat(chat, unreadCount: nil), .chat(withoutPhoto, unreadCount: nil), .channel(channel), .channel(secondChannel)]),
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


/// Показывает фото и отсутствие фото в штатном каталоге без рабочего аккаунта.
private extension WorkspaceAvatarSource {
    static func fixture(scopeID: WorkspaceSignedInScope.ID) -> Self {
        Self(scopeID: scopeID, subscribe: { userID in
            let stream = AsyncStream<MobileAvatar> { continuation in
                if userID == "00000000-0000-0000-0000-000000000001",
                   let data = Data(base64Encoded: sample, options: .ignoreUnknownCharacters) {
                    continuation.yield(.ready(bytes: data))
                } else {
                    continuation.yield(.missing)
                }
                continuation.finish()
            }
            return WorkspaceAvatarSubscription(next: {
                var iterator = stream.makeAsyncIterator()
                return await iterator.next()
            }, close: {})
        })
    }

    // Небольшая тестовая фотография совы из системной коллекции macOS.
    static let sample = """
/9j/4AAQSkZJRgABAQAASABIAAD/4QD6RXhpZgAATU0AKgAAAAgACgEGAAMAAAABAAIAAAESAAMAAAABAAEAAAEaAAUAAAABAAAA
hgEbAAUAAAABAAAAjgEoAAMAAAABAAIAAAExAAIAAAAeAAAAlgEyAAIAAAAUAAAAtAFCAAQAAAABAAACAAFDAAQAAAABAAACAIdp
AAQAAAABAAAAyAAAAAAAAABIAAAAAQAAAEgAAAABQWRvYmUgUGhvdG9zaG9wIENTNSBNYWNpbnRvc2gAMjAxMTowNTowMyAyMTo0
MDo1MAAAA6ABAAMAAAABAAEAAKACAAQAAAABAAAAUKADAAQAAAABAAAAUAAAAAD/7QA4UGhvdG9zaG9wIDMuMAA4QklNBAQAAAAA
AAA4QklNBCUAAAAAABDUHYzZjwCyBOmACZjs+EJ+/8AAEQgAUABQAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgME
BQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYn
KCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4
ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//E
ALURAAIBAgQEAwQHBQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4
OTpDREVGR0hJSlNUVVZXWFlaY2RlZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXG
x8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5+v/bAEMAAgICAgICAwICAwUDAwMFBgUFBQUGCAYGBgYGCAoICAgICAgKCgoK
CgoKCgwMDAwMDA4ODg4ODw8PDw8PDw8PD//bAEMBAgICBAQEBwQEBxALCQsQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ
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
3WqWP//Z
"""
}
