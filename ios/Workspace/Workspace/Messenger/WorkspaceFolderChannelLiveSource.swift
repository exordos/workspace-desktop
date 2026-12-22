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
            },
            execute: { command in
                do {
                    let folders = try auth.subscribeToFolders(owner: owner, generation: generation)
                    defer { folders.close() }
                    try await folders.execute(command: command)
                } catch SessionError.Closed, SessionError.SessionUnavailable, SessionError.LogoutPending {
                    throw MobileFolderCommandError.StaleSession
                }
            },
            createTopic: { streamID, topicID, name in
                try await auth.createMobileTopic(owner: owner, generation: generation,
                    streamId: streamID.uuidString, topicId: topicID.uuidString, name: name)
            },
            renameTopic: { streamID, topicID, name in
                try await auth.renameMobileTopic(owner: owner, generation: generation,
                    streamId: streamID.uuidString, topicId: topicID.uuidString, name: name)
            },
            setTopicNotifications: { streamID, topicID, mode in
                try await auth.setMobileTopicNotifications(owner: owner, generation: generation,
                    streamId: streamID.uuidString, topicId: topicID.uuidString, mode: mode)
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
        case .refreshFailed: .failed
        }
        folders = mobile.folders?.compactMap { folder in
            guard let id = UUID(uuidString: folder.id) else { return nil }
            return WorkspaceFolderChannelFolder(mobile: folder, id: .folder(id), title: folder.title)
        }
        allChats = WorkspaceFolderChannelFolder(
            mobile: mobile.allChats,
            id: .allChats,
            title: mobile.allChats.title.isEmpty ? workspaceLocalized("All chats") : mobile.allChats.title
        )
    }
}

private extension WorkspaceFolderChannelFolder {
    /// Переносит строки в порядке Rust, пропуская только некорректные адреса.
    init(mobile: MobileFolder, id: ID, title: String) {
        var rows: [WorkspaceFolderChannelRow] = []
        var items: [WorkspaceFolderChannelRow.ID: WorkspaceFolderChannelItem] = [:]
        for mobileRow in mobile.rows {
            guard let row = WorkspaceFolderChannelRow(mobile: mobileRow) else { continue }
            rows.append(row)
            if let itemID = mobileRow.itemId {
                items[row.id] = WorkspaceFolderChannelItem(id: itemID, pinned: mobileRow.pinned)
            }
        }
        self.init(
            id: id,
            title: title,
            unreadCount: mobile.unread,
            rows: rows,
            isCustom: mobile.isCustom,
            allowsPin: mobile.allowsPin,
            items: items
        )
    }
}

private func workspacePreviewAuthor(_ author: MobilePreviewAuthor) -> String {
    switch author {
    case .own: workspaceLocalized("You")
    case let .named(name): name
    }
}

private extension WorkspaceFolderChannelRow {
    /// Сохраняет разные маршруты личных чатов и каналов.
    init?(mobile: MobileFolderRow) {
        let date = mobile.lastMessageAt.flatMap(workspaceMessengerDate)
        switch mobile.kind {
        case .direct:
            var chat = WorkspaceChatListRow(
                id: mobile.id, title: mobile.title, preview: mobile.preview, lastMessageAt: date
            )
            chat.peerID = mobile.peerId
            chat.defaultTopicID = mobile.defaultTopicId.flatMap(UUID.init(uuidString:))
            chat.peerUsername = mobile.peerUsername
            chat.peerEmail = mobile.peerEmail
            self = .chat(chat, unreadCount: mobile.unread)
        case .channel:
            guard let id = UUID(uuidString: mobile.id) else { return nil }
            self = .channel(.init(
                id: id,
                title: mobile.title,
                preview: mobile.preview,
                lastMessageAt: date,
                unreadCount: mobile.unread,
                topics: mobile.topics.compactMap(WorkspaceFolderChannelTopic.init(mobile:)),
                author: mobile.author.map(workspacePreviewAuthor)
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
            unreadCount: mobile.unread,
            author: mobile.author.map(workspacePreviewAuthor),
            color: mobile.color,
            notificationMode: mobile.notificationMode,
            notificationChoices: mobile.notificationChoices
        )
    }
}
