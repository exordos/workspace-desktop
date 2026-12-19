import Foundation

extension WorkspaceChatListSource {
    /// Подключает экран к каталогу того же активного входа, который открыла оболочка.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        Self(
            subscribe: {
                let subscription = try auth.subscribeToChatList(owner: owner, generation: generation)
                return WorkspaceChatListSubscription(
                    next: {
                        await subscription.next().map(WorkspaceChatListSnapshot.init(mobile:))
                    },
                    close: { subscription.close() }
                )
            },
            retry: { try await auth.retryChatList(owner: owner, generation: generation) }
        )
    }
}

private extension WorkspaceChatListSnapshot {
    /// Берёт контекст события из Rust, чтобы модель могла проверить его актуальность.
    init(mobile: MobileChatList) {
        scopeID = WorkspaceSignedInScope(
            context: mobile.owner,
            generation: mobile.generation,
            projectName: nil
        ).id
        status = switch mobile.status {
        case .loading: .loading
        case .ready: .ready
        case .failed: .failed
        }
        rows = mobile.rows?.map(WorkspaceChatListRow.init(mobile:))
    }
}

private extension WorkspaceChatListRow {
    /// Преобразует серверное время для локального форматирования строки.
    init(mobile: MobileChatRow) {
        let date = mobile.lastMessageAt.flatMap(workspaceMessengerDate)
        self.init(id: mobile.chatId, title: mobile.title, preview: mobile.preview, lastMessageAt: date)
        peerID = mobile.peerId
    }
}

/// Разбирает отметку времени каталога с дробными секундами или без них.
func workspaceMessengerDate(_ value: String) -> Date? {
    (try? Date.ISO8601FormatStyle(includingFractionalSeconds: true).parse(value))
        ?? (try? Date.ISO8601FormatStyle().parse(value))
}
