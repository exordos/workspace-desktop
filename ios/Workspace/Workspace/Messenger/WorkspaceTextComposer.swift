import SwiftUI

/// Многострочное поле с системной клавиатурой для отправки текста.
struct WorkspaceTextComposer: View {
    private enum Metrics {
        static let horizontalInset: CGFloat = 12
        static let verticalInset: CGFloat = 8
        static let fieldMinHeight: CGFloat = 48
        static let cornerRadius: CGFloat = 12
        static let sendSize: CGFloat = 40
        static let sendHitSize: CGFloat = 44
    }

    let model: WorkspaceTextComposerModel
    let sendText: (String) async throws -> String

    var history: WorkspaceHistoryModel? = nil
    var openQuote: ((String) -> Void)? = nil

    @FocusState private var isEditing: Bool
    @State private var showingEmoji = false

    var body: some View {
        VStack(alignment: .leading, spacing: Metrics.verticalInset) {
            if let actionFailure = history?.actionFailure {
                Text(verbatim: actionFailure.message)
                    .font(.footnote)
                    .foregroundStyle(WorkspaceColors.error)
            }
            if let history, let mode = history.editMode {
                WorkspaceMessageEditBanner(mode: mode, cancel: history.cancelEdit)
                    .disabled(history.isSavingEdit)
            } else if model.hasDraftWriteFailure {
                VStack(alignment: .leading, spacing: 0) {
                    Text("Couldn’t save the draft.")
                        .font(.footnote)
                        .foregroundStyle(WorkspaceColors.error)
                    Button("Try again", action: model.retryDraftSave)
                        .font(.footnote.weight(.semibold))
                        .frame(minHeight: Metrics.sendHitSize)
                }
            } else if let failure = model.failure {
                failureNotice(failure)
            } else if model.availability == .encryptedLocked {
                Text("A key is required to send protected messages.")
                    .font(.footnote)
                    .foregroundStyle(WorkspaceColors.secondaryText)
            } else if model.availability == .unavailable {
                Text("Sending is unavailable in this conversation.")
                    .font(.footnote)
                    .foregroundStyle(WorkspaceColors.secondaryText)
            }

            if history?.editMode == nil, model.replySource != nil {
                quotePreview
            }
            if let attachment {
                WorkspaceAttachmentDraftNotice(model: attachment)
            }

            HStack(alignment: .bottom, spacing: 6) {
                HStack(alignment: .bottom, spacing: 3) {
                    normalControls
                }
                .background(WorkspaceColors.background, in: .rect(cornerRadius: Metrics.cornerRadius))
                if hasSendAction { actionButton.padding(.bottom, 2) }
            }
        }
        .padding(.horizontal, Metrics.horizontalInset)
        .padding(.vertical, Metrics.verticalInset)
        .background {
            WorkspaceColors.Chat.rowFill
                .clipShape(.rect(topLeadingRadius: Metrics.cornerRadius, topTrailingRadius: Metrics.cornerRadius))
                .ignoresSafeArea(edges: .bottom)
        }
        .sheet(isPresented: $showingEmoji) {
            WorkspaceReactionPicker { emoji in
                guard !isFieldDisabled, !model.isSubmitting else { return }
                updateText(text() + emoji.glyph)
            }
        }
        .onChange(of: model.availability) { _, value in
            if !value.canType, history?.editMode == nil { isEditing = false }
        }
        .onChange(of: model.replySelection) { _, _ in
            if model.availability == .ready { isEditing = true }
        }
        .onChange(of: history?.editMode?.target) { _, target in
            if target != nil { isEditing = true }
        }
    }

    /// Показывает оригинал отдельной короткой строкой над полем и позволяет убрать ссылку.
    private var quotePreview: some View {
        let row = history?.replyPreview
        return HStack(spacing: 8) {
            RoundedRectangle(cornerRadius: 2)
                .fill(WorkspaceColors.accent)
                .frame(width: 3, height: 32)
                .accessibilityHidden(true)
            Button {
                if let source = model.replySource { openQuote?(source) }
            } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(row?.direction == .outgoing ? "Replying to yourself" : "Replying to a message")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(WorkspaceColors.accent)
                    Text(verbatim: row?.forwardCard?.text ?? row?.quote?.answer ?? row?.body ?? String(localized: "Original outside the visible history"))
                        .font(.footnote)
                        .foregroundStyle(WorkspaceColors.secondaryText)
                        .lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.plain)
            .disabled(model.availability != .ready)
            Button {
                model.selectReply(nil)
            } label: {
                Image(systemName: "xmark")
                    .frame(width: Metrics.sendHitSize, height: Metrics.sendHitSize)
            }
            .buttonStyle(.plain)
            .foregroundStyle(WorkspaceColors.secondaryText)
            .disabled(model.isSubmitting)
            .accessibilityLabel("Remove quote")
            .accessibilityIdentifier("workspace.composer.remove-quote")
        }
        .accessibilityIdentifier("workspace.composer.quote")
    }

    @ViewBuilder
    private var normalControls: some View {
        if let attachment {
            WorkspaceAttachmentPicker(model: attachment)
                .padding(.bottom, 2)
                .disabled(model.isSubmitting)
        }
        TextField(
            history?.editMode == nil ? LocalizedStringKey("Message") : LocalizedStringKey("Edit message"),
            text: Binding(get: { text() }, set: { updateText($0) }),
            prompt: history?.editMode == nil ? Text("Message…") : Text("Edit message…"),
            axis: .vertical
        )
        .font(.body)
        .foregroundStyle(WorkspaceColors.primaryText)
        .lineLimit(1...5)
        .padding(.leading, attachment == nil ? Metrics.horizontalInset : 0)
        .padding(.trailing, 0)
        .padding(.vertical, 12)
        .frame(minHeight: Metrics.fieldMinHeight)
        .focused($isEditing)
        .disabled(isFieldDisabled)
        .accessibilityIdentifier(history?.editMode == nil ? "workspace.composer.message" : "workspace.composer.edit")

        Button { showingEmoji = true } label: {
            Image(systemName: "face.smiling")
                .foregroundStyle(WorkspaceColors.secondaryText)
                .frame(width: Metrics.sendHitSize, height: Metrics.sendHitSize)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(isFieldDisabled || model.isSubmitting)
        .accessibilityLabel("Insert emoji")
    }

    /// Скрепка относится только к обычному черновику разрешённого разговора.
    private var attachment: WorkspaceAttachmentDraftModel? {
        guard let history, history.editMode == nil, let attachment = history.attachment,
              attachment.isAvailable || attachment.hasPendingAttachment else { return nil }
        return attachment
    }

    private var hasSendAction: Bool {
        history?.editMode != nil || model.hasMessage || attachment?.hasPendingAttachment == true
    }

    private var canSend: Bool {
        guard let attachment, attachment.hasPendingAttachment else { return model.canSubmit }
        return attachment.isAvailable && attachment.isReady && model.canSubmit(includesAttachment: true)
    }

    private var isFieldDisabled: Bool {
        guard let history, history.editMode != nil else { return !model.availability.canType }
        return history.status != .ready || history.isSavingEdit
    }

    /// Использует тот же TextField и отдельные буферы для отправки и правки.
    private func text() -> String { history?.editMode?.text ?? model.draft }

    /// Изменение уже отправленного сообщения не перезаписывает черновик.
    private func updateText(_ text: String) {
        if let history, history.editMode != nil {
            history.updateEditText(text)
        } else {
            model.edit(text)
        }
    }

    private var actionButton: some View {
        let editing = history?.editMode != nil
        let isSubmitting = editing ? history?.isSavingEdit == true : model.isSubmitting
        let enabled = editing ? history?.editMode?.canSave == true && !isFieldDisabled : canSend
        let label: LocalizedStringKey = editing
            ? (isSubmitting ? "Saving changes" : "Save changes")
            : (isSubmitting ? "Queueing message" : "Send message")
        return Button(action: submit) {
            Group {
                if isSubmitting {
                    ProgressView().tint(Color(uiColor: .black))
                } else {
                    Image(systemName: editing ? "checkmark" : "paperplane")
                        .font(.title3)
                }
            }
            .foregroundStyle(Color(uiColor: .black))
            .frame(width: Metrics.sendSize, height: Metrics.sendSize)
            .background(
                enabled || isSubmitting
                    ? Color(red: 1, green: 132.0 / 255, blue: 56.0 / 255)
                    : Color(uiColor: .tertiarySystemFill),
                in: .rect(cornerRadius: Metrics.cornerRadius)
            )
            .frame(width: Metrics.sendHitSize, height: Metrics.sendHitSize)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .accessibilityLabel(Text(label))
        .accessibilityIdentifier(editing ? "workspace.composer.save" : "workspace.composer.send")
    }

    private func failureNotice(_ failure: WorkspaceTextComposerFailure) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(verbatim: failure.message)
                .font(.footnote)
                .foregroundStyle(WorkspaceColors.error)
            if failure == .queueWriteFailed || failure == .quoteUnavailable {
                Button("Try again", action: submit)
                    .font(.footnote.weight(.semibold))
                    .frame(minHeight: Metrics.sendHitSize)
                    .disabled(!canSend)
            }
        }
    }

    private func submit() {
        if let history, history.editMode != nil {
            Task { await history.saveEdit() }
        } else {
            Task {
                // Проверяем карточку ещё раз после перехода в задачу.
                guard canSend, history?.editMode == nil else { return }
                if let attachment, attachment.isReady {
                    await model.submit(
                        includesAttachment: true,
                        sendDraft: attachment.sendDraft,
                        sendText: attachment.send
                    )
                } else {
                    await model.submit(sendText: sendText)
                }
            }
        }
    }
}

#Preview("Empty draft") {
    WorkspaceTextComposerPreview()
        .preferredColorScheme(.dark)
}

#Preview("Typed draft") {
    WorkspaceTextComposerPreview(draft: "Текст сообщения")
        .preferredColorScheme(.dark)
}

private struct WorkspaceTextComposerPreview: View {
    @State private var model: WorkspaceTextComposerModel

    init(draft: String = "") {
        let route = WorkspaceHistoryRoute(
            scopeID: .init(owner: .init(
                accountID: "preview",
                organizationID: "preview",
                server: "https://example.test",
                projectID: "preview",
                userID: "preview"
            ), generation: 1),
            chatID: .init(rawValue: "preview")
        )
        let model = WorkspaceTextComposerModel(route: route)
        model.updateAvailability(.ready)
        model.edit(draft)
        _model = State(initialValue: model)
    }

    var body: some View {
        Color.clear.safeAreaInset(edge: .bottom, spacing: 0) {
            WorkspaceTextComposer(model: model, sendText: { _ in UUID().uuidString })
        }
    }
}
