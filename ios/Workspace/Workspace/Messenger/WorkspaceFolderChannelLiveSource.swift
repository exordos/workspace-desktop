import Foundation

extension WorkspaceFolderChannelSource {
    /// Читает только папки текущего подтверждённого входа через Rust.
    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        Self(
            subscribe: {
                let folders = try auth.subscribeToFolders(owner: owner, generation: generation)
                return WorkspaceFolderChannelSubscription(
                    next: { await folders.next().map(WorkspaceFolderChannelSnapshot.init(mobile:)) },
                    close: { folders.close() }
                )
            },
            retry: {
                let folders = try auth.subscribeToFolders(owner: owner, generation: generation)
                defer { folders.close() }
                try folders.retry()
            }
        )
    }
}

private extension WorkspaceFolderChannelSnapshot {
    /// Сохраняет подтверждённый пустой список и отдельный системный каталог.
    init(mobile: MobileFolderSnapshot) {
        scopeID = WorkspaceSignedInScope(
            context: mobile.owner,
            generation: mobile.generation,
            projectName: nil
        ).id
        status = switch mobile.status {
        case .pending, .needsRefresh: .loading
        case .ready: .ready
        }
        folders = mobile.folders?.compactMap { folder in
            guard let id = UUID(uuidString: folder.id) else { return nil }
            return WorkspaceFolderChannelFolder(mobile: folder, id: .folder(id), title: folder.title)
        }
        allChats = WorkspaceFolderChannelFolder(
            mobile: mobile.allChats,
            id: .allChats,
            title: mobile.allChats.title.isEmpty ? String(localized: "All chats") : mobile.allChats.title
        )
    }
}

private extension WorkspaceFolderChannelFolder {
    /// Переносит строки в порядке Rust, пропуская только некорректные адреса.
    init(mobile: MobileFolder, id: ID, title: String) {
        self.init(id: id, title: title, unreadCount: mobile.unread, rows: mobile.rows.compactMap {
            WorkspaceFolderChannelRow(mobile: $0)
        })
    }
}

private extension WorkspaceFolderChannelRow {
    /// Сохраняет разные маршруты личных чатов и каналов.
    init?(mobile: MobileFolderRow) {
        let date = mobile.lastMessageAt.flatMap(workspaceMessengerDate)
        switch mobile.kind {
        case .direct:
            self = .chat(
                .init(id: mobile.id, title: mobile.title, preview: mobile.preview, lastMessageAt: date),
                unreadCount: mobile.unread
            )
        case .channel:
            guard let id = UUID(uuidString: mobile.id) else { return nil }
            self = .channel(.init(
                id: id,
                title: mobile.title,
                preview: mobile.preview,
                lastMessageAt: date,
                unreadCount: mobile.unread,
                topics: mobile.topics.compactMap(WorkspaceFolderChannelTopic.init(mobile:))
            ))
        }
    }
}

private extension WorkspaceFolderChannelTopic {
    /// Передаёт доступную тему и её счётчик без вывода новых прав из данных Swift.
    init?(mobile: MobileFolderTopic) {
        guard let id = UUID(uuidString: mobile.id) else { return nil }
        self.init(
            id: id,
            title: mobile.title,
            preview: mobile.preview,
            lastMessageAt: mobile.lastMessageAt.flatMap(workspaceMessengerDate),
            unreadCount: mobile.unread
        )
    }
}
