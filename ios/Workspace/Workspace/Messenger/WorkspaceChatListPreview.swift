#if DEBUG
import SwiftUI

extension WorkspaceChatListSource {
    /// Каталог из тестовых данных для Preview и запуска без рабочего профиля.
    static func fixture(
        scopeID: WorkspaceSignedInScope.ID,
        state: WorkspaceChatListSnapshot.Status = .ready,
        empty: Bool = false
    ) -> Self {
        let rows: [WorkspaceChatListRow] = [
            .init(
                id: "fixture-1",
                title: "Alex Morgan",
                preview: "The build is ready for review.",
                lastMessageAt: .now
            ),
            .init(
                id: "fixture-2",
                title: "Taylor Chen",
                preview: "Let’s meet after the demo.",
                lastMessageAt: nil
            ),
        ]
        let snapshot = WorkspaceChatListSnapshot(
            scopeID: scopeID,
            status: state,
            rows: state == .ready ? (empty ? [] : rows) : nil
        )
        return Self(
            subscribe: {
                let feed = AsyncStream<WorkspaceChatListSnapshot>.makeStream()
                feed.continuation.yield(snapshot)
                return WorkspaceChatListSubscription(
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

/// Открывает один и тот же экран с разными состояниями источника каталога.
@MainActor
private func chatListPreview(
    state: WorkspaceChatListSnapshot.Status = .ready,
    empty: Bool = false
) -> some View {
    let scopeID = WorkspaceSignedInScope.ID(
        owner: .init(
            accountID: "preview",
            organizationID: "preview",
            server: "https://preview.example",
            projectID: "preview",
            userID: "preview"
        ),
        generation: 1
    )
    return NavigationStack {
        WorkspaceChatListScreen(
            scopeID: scopeID,
            source: .fixture(scopeID: scopeID, state: state, empty: empty),
            historySource: { .fixture(route: $0) }
        )
    }
}

#Preview("Chats · Light") {
    chatListPreview()
        .preferredColorScheme(.light)
}

#Preview("Chats · Dark") {
    chatListPreview()
        .preferredColorScheme(.dark)
}

#Preview("Chats · Loading") {
    chatListPreview(state: .loading)
}

#Preview("Chats · Empty") {
    chatListPreview(empty: true)
}

#Preview("Chats · Error") {
    chatListPreview(state: .failed)
}
#endif
