import SwiftUI

/// Показывает подтверждённые реакции под сообщением.
struct WorkspaceMessageReactionChips: View {
    let actions: WorkspaceMessageActions
    let pending: Set<WorkspaceMessageActions.Request>
    let perform: (WorkspaceMessageActions.Request) -> Void
    let loadNames: (String, @MainActor (String, String) -> Void) async -> Void
    @State private var names: [String: String] = [:]
    @State private var selectedReaction: String?
    private static let tapTarget: CGFloat = 44
    private static let topInset: CGFloat = 4
    private static let bottomInset = WorkspaceMetrics.Chat.rowPadding

    /// Возвращает участников только для полного списка с подтверждёнными именами.
    private func participants(_ reaction: WorkspaceMessageReaction) -> [String]? {
        guard let users = reaction.completeUsers else { return nil }
        return users
    }

    /// Находит актуальную реакцию для открытого списка.
    private var selectedParticipants: [String]? {
        guard let reaction = actions.reactions.first(where: { $0.id == selectedReaction }) else { return nil }
        return participants(reaction)
    }

    var body: some View {
        ViewThatFits(in: .horizontal) {
            chips.fixedSize(horizontal: true, vertical: false)
            ScrollView(.horizontal) { chips }
                .scrollBounceBehavior(.basedOnSize)
                .scrollIndicators(.hidden)
        }
        .onChange(of: selectedParticipants) { _, users in
            if users == nil { selectedReaction = nil }
        }
        .sheet(isPresented: Binding(
            get: { selectedParticipants != nil && selectedReaction != nil },
            set: { if !$0 { selectedReaction = nil } }
        )) {
            NavigationStack {
                List(selectedParticipants ?? [], id: \.self) { id in
                    HStack {
                        WorkspaceCatalogAvatar(title: names[id] ?? workspaceLocalized("Unknown member"), userID: id, initialsSize: 14)
                            .frame(width: 36, height: 36)
                        Text(verbatim: names[id] ?? workspaceLocalized("Unknown member"))
                    }
                }
                .workspaceNavigationTitle("Reaction participants")
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { selectedReaction = nil }
                    }
                }
            }
            .task(id: selectedParticipants) {
                names = [:]
                guard let selectedReaction else { return }
                await loadNames(selectedReaction) { id, name in
                    guard !Task.isCancelled, self.selectedReaction == selectedReaction else { return }
                    names[id] = name
                }
            }
        }
    }

    /// Укладывает компактные чипы в ряд, который при необходимости можно прокрутить.
    private var chips: some View {
        HStack(spacing: 4) {
            ForEach(actions.reactions) { reaction in
                chip(reaction)
            }
        }
    }

    /// Показывает счётчик даже без разрешения изменить реакцию.
    @ViewBuilder
    private func chip(_ reaction: WorkspaceMessageReaction) -> some View {
        let label = HStack(spacing: 4) {
            Text(reaction.emoji.glyph)
            if let users = participants(reaction), (1...5).contains(users.count),
               users.allSatisfy({ actions.participantNames[$0] != nil }) {
                HStack(spacing: -3) {
                    ForEach(users, id: \.self) { id in
                        WorkspaceCatalogAvatar(title: actions.participantNames[id] ?? "", userID: id, initialsSize: 8)
                            .frame(width: 18, height: 18)
                    }
                }
            } else {
                Text(reaction.count, format: .number)
                    .monospacedDigit()
            }
        }
        .font(.caption)
        .padding(.horizontal, 6)
        .padding(.vertical, 4)
        .frame(minHeight: Self.tapTarget - Self.topInset - Self.bottomInset)
        .foregroundStyle(WorkspaceColors.primaryText)
        .background(
            reaction.isOwn ? WorkspaceColors.Chat.accent : WorkspaceColors.Chat.reactionFill,
            in: Capsule()
        )
        // Прозрачные отступы входят в область нажатия между сообщениями.
        .padding(.top, Self.topInset)
        .padding(.bottom, Self.bottomInset)
        .frame(minWidth: Self.tapTarget)
        .contentShape(Rectangle())

        if let request = actions.toggle(reaction.emoji) {
            Button {
                perform(request)
            } label: {
                label
            }
            .buttonStyle(.plain)
            .disabled(actions.isReactionPending(reaction.id, in: pending))
            .accessibilityLabel(Text(reaction.emoji.name))
            .accessibilityValue(Text(reaction.accessibilityValue))
            .accessibilityHint(reaction.isOwn ? Text("Remove reaction") : Text("Add reaction"))
            .accessibilityAddTraits(reaction.isOwn ? .isSelected : [])
            .modifier(ReactionParticipantsAction(available: participants(reaction) != nil) {
                selectedReaction = reaction.id
            })
        } else {
            label
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(Text(reaction.emoji.name))
                .accessibilityValue(Text(reaction.accessibilityValue))
                .modifier(ReactionParticipantsAction(available: participants(reaction) != nil) {
                    selectedReaction = reaction.id
                })
        }
    }
}

/// Добавляет отдельное действие просмотра, сохраняя обычное нажатие на реакцию.
private struct ReactionParticipantsAction: ViewModifier {
    let available: Bool
    let show: () -> Void

    /// Показывает действие только при наличии полного списка.
    func body(content: Content) -> some View {
        if available {
            content
                .contextMenu { Button("Reaction participants", action: show) }
                .accessibilityAction(named: Text("Reaction participants"), show)
        } else {
            content
        }
    }
}

/// Содержимое системного контекстного меню для строки истории.
struct WorkspaceMessageActionsMenu: View {
    let actions: WorkspaceMessageActions
    let pending: Set<WorkspaceMessageActions.Request>
    let perform: (WorkspaceMessageActions.Request) -> Void
    let chooseReaction: () -> Void

    var body: some View {
        if actions.allowsReactions && !actions.quickEmoji.isEmpty {
            Section {
                ForEach(actions.quickEmoji) { emoji in
                    if let request = actions.toggle(emoji) {
                        Button {
                            perform(request)
                        } label: {
                            Text("\(emoji.glyph) \(emoji.name)")
                        }
                        .disabled(actions.isReactionPending(emoji.id, in: pending))
                        .accessibilityHint(
                            request.action == .reaction(emojiID: emoji.id, add: false)
                                ? Text("Remove reaction") : Text("Add reaction")
                        )
                    }
                }
                Button(action: chooseReaction) {
                    Label("More reactions", systemImage: "face.smiling")
                }
            }
        }
        if let starred = actions.starred {
            Button { perform(.init(target: actions.target, action: .star(!starred))) } label: {
                Label(starred ? "Remove bookmark" : "Bookmark", systemImage: starred ? "bookmark.slash" : "bookmark")
            }
        }
        if actions.canCopyLink {
            Button { perform(.init(target: actions.target, action: .copyLink)) } label: {
                Label("Copy link", systemImage: "link")
            }
        }
        if let request = actions.editRequest {
            Button {
                perform(request)
            } label: {
                Label("Edit", systemImage: "pencil")
            }
            .disabled(pending.contains(request))
        }
        if let request = actions.deleteRequest {
            Button(role: .destructive) {
                perform(request)
            } label: {
                Label("Delete", systemImage: "trash")
            }
            .disabled(pending.contains(request))
        }
    }
}

/// Системный лист выбора реакции из общего каталога.
struct WorkspaceReactionPicker: View {
    let select: (WorkspaceMessageReactionEmoji) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVGrid(columns: Array(repeating: GridItem(.flexible()), count: 8)) {
                    ForEach(WorkspaceMessageReactionEmoji.catalog.filter {
                        query.isEmpty || $0.name.localizedCaseInsensitiveContains(query) || $0.glyph.contains(query)
                    }) { emoji in
                        Button {
                            select(emoji)
                            dismiss()
                        } label: {
                            Text(emoji.glyph).font(.title2).frame(minWidth: 40, minHeight: 44)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Text(emoji.name))
                    }
                }.padding()
            }
            .searchable(text: $query, prompt: Text("Search reactions"))
            .navigationTitle(Text("Reactions"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } } }
        }
    }
}

/// Показывает исходное сообщение над полем и позволяет вернуться к черновику.
struct WorkspaceMessageEditBanner: View {
    let mode: WorkspaceMessageEditMode
    let cancel: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Editing message")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(WorkspaceColors.Chat.accent)
                Text(mode.originalText)
                    .font(.subheadline)
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .lineLimit(1)
            }
            .padding(.leading, 8)
            .overlay(alignment: .leading) {
                Capsule()
                    .fill(WorkspaceColors.Chat.accent)
                    .frame(width: 2)
                    .accessibilityHidden(true)
            }

            Spacer(minLength: 0)

            Button(action: cancel) {
                Image(systemName: "xmark")
                    .font(.subheadline)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundStyle(WorkspaceColors.secondaryText)
            .accessibilityLabel(Text("Cancel editing"))
        }
        .padding(.horizontal, 8)
        .background(WorkspaceColors.Chat.rowFill, in: RoundedRectangle(cornerRadius: 8))
    }
}
