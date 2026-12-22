import SwiftUI

/// Ключ системного перехода к упоминаниям.
struct WorkspaceMentionsDestination: Hashable {}

/// Переход к личным закладкам.
struct WorkspaceMarkedDestination: Hashable {}

/// Загрузка страниц привязана к владельцу и поколению текущего экрана.
struct WorkspaceMentionsSource: Sendable {
    let load: @Sendable (Bool, String?) async throws -> MobileMentionPage

    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        Self(load: { unread, marker in
            try await auth.loadMobileMentions(owner: owner, generation: generation, unread: unread, marked: false, marker: marker)
        })
    }
}

/// Упоминания открывают только разговоры, подтверждённые текущим каталогом.
struct WorkspaceMentionsScreen: View {
    let scopeID: WorkspaceSignedInScope.ID
    let source: WorkspaceMentionsSource
    let folders: WorkspaceFolderChannelModel
    var marked = false
    @State private var unread = false
    @State private var rows: [MobileMention] = []
    @State private var next: String?
    @State private var loading = false
    @State private var requestID = UUID()
    @State private var failed = false
    @State private var attempt = UUID()

    var body: some View {
        VStack {
            if !marked {
            Picker("Mentions", selection: $unread) {
                Text("All").tag(false)
                Text("Unread").tag(true)
            }
            .pickerStyle(.segmented)
            .padding()
            }
            if rows.isEmpty && loading {
                WorkspaceScreenStatus(state: .loading(title: workspaceLocalized("Loading mentions")))
            } else if rows.isEmpty && failed {
                WorkspaceScreenStatus(state: .error(title: workspaceLocalized("Couldn’t load mentions"), message: nil, retryTitle: workspaceLocalized("Try again"), retry: { attempt = UUID() }))
            } else if rows.isEmpty {
                WorkspaceScreenStatus(state: .empty(title: marked ? workspaceLocalized("No bookmarks") : workspaceLocalized("No mentions"), message: nil))
            } else {
                List {
                    ForEach(rows, id: \.id) { row in
                        if let destination = destination(row) {
                            NavigationLink(value: destination) { mention(row) }
                        } else {
                            VStack(alignment: .leading) {
                                mention(row)
                                Text("Conversation unavailable").font(.caption)
                            }.foregroundStyle(.secondary)
                        }
                    }
                    if failed {
                        Button("Try again") { attempt = UUID() }
                    } else if next != nil {
                        Button("Load more") { Task { await loadPage(marker: next, filter: unread) } }
                            .disabled(loading)
                    }
                }
                .listStyle(.plain)
            }
        }
        .workspaceNavigationTitle(marked ? "Bookmarked messages" : "Mentions")
        .task(id: "\(unread)-\(attempt)") {
            rows = []
            next = nil
            loading = false
            requestID = UUID()
            await loadPage(marker: nil, filter: unread)
        }
    }

    private func mention(_ row: MobileMention) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(row.author ?? workspaceLocalized("Unknown author")).font(.headline)
                if !row.read { Circle().fill(.blue).frame(width: 8, height: 8) }
            }
            Text(row.preview ?? workspaceLocalized("Message")).font(.subheadline).lineLimit(2)
        }
    }

    /// Выбирает личку или точную тему только из каталога того же входа.
    private func destination(_ row: MobileMention) -> WorkspaceChatDestination? {
        guard let messageID = UUID(uuidString: row.id),
              folders.accepts(scopeID: scopeID),
              let catalog = folders.folders.first(where: { $0.id == .allChats }),
              let item = catalog.rows.first(where: { $0.streamID.lowercased() == row.streamId.lowercased() }) else { return nil }
        switch item {
        case let .chat(chat, _):
            guard let topicID = UUID(uuidString: row.topicId), chat.defaultTopicID == topicID else { return nil }
            return .init(route: .init(scopeID: scopeID, chatID: chat.id, expectedTopicID: topicID), title: chat.title, mentionID: messageID.uuidString)
        case let .channel(channel):
            guard let topicID = UUID(uuidString: row.topicId), let topic = channel.topics.first(where: { $0.id == topicID }) else { return nil }
            return .init(route: .init(scopeID: scopeID, streamID: channel.id, topicID: topicID), title: topic.title, mentionID: messageID.uuidString, channelTitle: channel.title, topicColor: topic.color)
        }
    }

    @MainActor private func loadPage(marker: String?, filter: Bool) async {
        guard !loading else { return }
        loading = true
        failed = false
        let request = requestID
        defer { if request == requestID { loading = false } }
        do {
            let page = try await source.load(filter, marker)
            guard !Task.isCancelled, filter == unread, request == requestID else { return }
            let existing = Set(rows.map(\.id))
            rows.append(contentsOf: page.rows.filter { !existing.contains($0.id) })
            next = page.next == marker ? nil : page.next
        } catch {
            guard !Task.isCancelled, filter == unread, request == requestID else { return }
            rows = []
            next = nil
            failed = true
        }
    }
}

/// Список локальных черновиков текущего подтверждённого входа.
struct WorkspaceDraftsDestination: Hashable {}

struct WorkspaceDraftsSource: Sendable {
    let load: @Sendable () async throws -> [MobileActivityDraft]

    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        Self(load: { try auth.loadMobileActivityDrafts(owner: owner, generation: generation) })
    }
}

struct WorkspaceDraftsScreen: View {
    let scopeID: WorkspaceSignedInScope.ID
    let source: WorkspaceDraftsSource
    let folders: WorkspaceFolderChannelModel
    @State private var rows: [MobileActivityDraft] = []
    @State private var loading = true
    @State private var failed = false
    @State private var attempt = UUID()
    @State private var limit = 30

    var body: some View {
        Group {
            if loading {
                WorkspaceScreenStatus(state: .loading(title: workspaceLocalized("Loading drafts")))
            } else if failed {
                WorkspaceScreenStatus(state: .error(title: workspaceLocalized("Couldn’t load drafts"), message: nil, retryTitle: workspaceLocalized("Try again"), retry: { attempt = UUID() }))
            } else if visibleRows.isEmpty {
                WorkspaceScreenStatus(state: .empty(title: workspaceLocalized("No local drafts"), message: nil))
            } else {
                List {
                    ForEach(Array(visibleRows.prefix(limit)), id: \.id) { row in
                        VStack(alignment: .leading, spacing: 4) {
                            Text(row.preview).lineLimit(2)
                            Text("Preview only — opening this draft isn’t supported yet")
                                .font(.caption).foregroundStyle(.secondary)
                        }
                    }
                    if visibleRows.count > limit {
                        Button("Load more") { limit += 30 }
                    }
                }.listStyle(.plain)
            }
        }
        .workspaceNavigationTitle("Drafts")
        .task(id: attempt) {
            loading = true
            failed = false
            do {
                let result = try await source.load()
                guard !Task.isCancelled else { return }
                rows = result
            } catch {
                guard !Task.isCancelled else { return }
                rows = []
                failed = true
            }
            loading = false
        }
    }

    /// Показывает только темы, подтверждённые каталогом этого же входа.
    private var visibleRows: [MobileActivityDraft] {
        guard folders.accepts(scopeID: scopeID),
              let catalog = folders.folders.first(where: { $0.id == .allChats }) else { return [] }
        return rows.filter { row in
            guard let item = catalog.rows.first(where: { $0.streamID.lowercased() == row.streamId.lowercased() }),
                  let topicID = UUID(uuidString: row.topicId) else { return false }
            switch item {
            case let .chat(chat, _): return chat.defaultTopicID == topicID
            case let .channel(channel): return channel.topics.contains { $0.id == topicID }
            }
        }
    }
}
