import SwiftUI

/// Команды одного открытого экрана. Обе используют его подписку и поколение входа.
struct WorkspaceForwardSource: Sendable {
    let load: @Sendable () throws -> [MobileForwardChat]
    let send: @Sendable ([String], String, String?) async throws -> Void
    var sendFragment: (@Sendable (String, String, String, String?) async throws -> Void)? = nil
}

/// Исходная строка и операции текущего открытия листа.
struct WorkspaceForwardRequest: Identifiable {
    let id = UUID()
    let messageIDs: [String]
    let source: WorkspaceForwardSource
    var fragment: String? = nil
}

/// Выбор существующей лички или темы, затем явное подтверждение пересылки.
struct WorkspaceForwardPicker: View {
    private struct Destination: Hashable {
        let chatID: String
        let topicID: String?
    }

    let request: WorkspaceForwardRequest
    let isCurrent: () -> Bool
    let dismiss: () -> Void
    let onSent: () -> Void

    @State private var chats: [MobileForwardChat] = []
    @State private var query = ""
    @State private var selected: Destination?
    @State private var submission: Destination?
    @State private var loading = true
    @State private var loadFailed = false
    @State private var sendFailed = false
    @State private var submissionFailed = false

    var body: some View {
        NavigationStack {
            List {
                if loading {
                    ProgressView()
                } else if loadFailed {
                    Text("Couldn’t load conversations")
                    Button("Retry", action: load)
                } else if filteredChats.isEmpty {
                    Text("No conversations found").foregroundStyle(.secondary)
                } else {
                    ForEach(filteredChats, id: \.id) { chat in
                        if chat.direct {
                            choice(.init(chatID: chat.id, topicID: nil), title: chat.title, subtitle: chat.email)
                        } else {
                            NavigationLink {
                                List(chat.topics, id: \.id) { topic in
                                    choice(.init(chatID: chat.id, topicID: topic.id), title: topic.title)
                                }
                                .onAppear { selected = nil }
                                .navigationTitle(Text(verbatim: chat.title))
                                .navigationBarTitleDisplayMode(.inline)
                                .toolbar { confirm }
                            } label: {
                                Text(verbatim: chat.title)
                            }
                        }
                    }
                }
            }
            .searchable(text: $query, prompt: "Find a conversation")
            .disabled(submission != nil)
            .navigationTitle(request.messageIDs.count == 1 ? "Forward message" : "Forward messages")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", action: dismiss).disabled(submission != nil)
                }
                confirm
            }
            .onChange(of: query) { _, _ in
                if let selected, !filteredChats.contains(where: { $0.id == selected.chatID }) {
                    self.selected = nil
                }
            }
        }
        .interactiveDismissDisabled(submission != nil)
        .task { load() }
        .task(id: submission) {
            guard let submission, !Task.isCancelled, isCurrent() else { return }
            await send(submission)
        }
        .alert("Couldn’t forward the message", isPresented: $sendFailed) {
            Button("OK", role: .cancel) {}
        }
    }

    /// Фильтрует видимый список по имени чата или адресу собеседника.
    private var filteredChats: [MobileForwardChat] {
        let text = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return chats }
        return chats.filter {
            $0.title.localizedStandardContains(text) || $0.email?.localizedStandardContains(text) == true
        }
    }

    /// Показывает адрес выбранной темы или лички с системной отметкой.
    private func choice(_ destination: Destination, title: String, subtitle: String? = nil) -> some View {
        Button {
            selected = destination
        } label: {
            HStack {
                VStack(alignment: .leading) {
                    Text(verbatim: title)
                    if let subtitle, !subtitle.isEmpty {
                        Text(verbatim: subtitle).font(.caption).foregroundStyle(.secondary)
                    }
                }
                Spacer()
                if selected == destination {
                    Image(systemName: "checkmark")
                }
            }
        }
        .disabled(submission != nil)
        .accessibilityAddTraits(selected == destination ? .isSelected : [])
    }

    /// Даёт подтвердить тот же выбор как в чате, так и в списке тем.
    private var confirm: some ToolbarContent {
        ToolbarItem(placement: .confirmationAction) {
            if submission != nil {
                ProgressView()
            } else {
                Button("Forward") { submission = selected }
                    .disabled(selected == nil || submissionFailed)
                    .accessibilityIdentifier("workspace.history.forward.confirm")
            }
        }
    }

    /// Повторно читает каталог только через исходную подписку.
    private func load() {
        defer { loading = false }
        do {
            chats = try request.source.load()
            loadFailed = false
        } catch {
            loadFailed = true
        }
    }

    /// Закрывает лист после постановки в очередь, если запрос ещё относится к нему.
    private func send(_ destination: Destination) async {
        guard !Task.isCancelled, isCurrent() else { return }
        do {
            if let fragment = request.fragment, let id = request.messageIDs.first,
               let sendFragment = request.source.sendFragment {
                try await sendFragment(id, fragment, destination.chatID, destination.topicID)
            } else if request.fragment == nil {
                try await request.source.send(request.messageIDs, destination.chatID, destination.topicID)
            } else {
                throw WorkspaceMessageActionFailure.unavailable
            }
            guard !Task.isCancelled, isCurrent() else { return }
            onSent()
            dismiss()
        } catch {
            guard !Task.isCancelled, isCurrent() else { return }
            submission = nil
            // Только подтверждённый отказ разрешает повтор из этого листа.
            if let error = error as? MobileHistoryError {
                switch error {
                case .ActionFailed, .MessageUnavailable, .ConversationUnavailable, .InvalidChat, .ActionBusy:
                    break
                default:
                    submissionFailed = true
                }
            } else {
                submissionFailed = true
            }
            sendFailed = true
        }
    }
}

/// Читаемая подпись и открытый текст пересылки из проекции Core.
struct WorkspaceForwardMessage: View {
    let card: MobileForwardCard

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Forwarded message")
                .font(WorkspaceType.caption)
                .foregroundStyle(.secondary)
            if let author = card.author, !author.isEmpty {
                Text(verbatim: author).fontWeight(.semibold)
            }
            if !card.text.isEmpty {
                Text(verbatim: card.text).textSelection(.enabled)
            }
        }
        .font(WorkspaceType.body)
        .foregroundStyle(WorkspaceColors.primaryText)
    }
}
