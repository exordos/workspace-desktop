import SwiftUI
import UIKit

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

    @State private var isEditing = false
    @State private var showingStickers = false

    @State private var showingPoll = false
    @State private var showingEmoji = false
    @State private var selection = NSRange(location: 0, length: 0)
    @State private var people: [WorkspaceMentionPerson] = []
    @State private var peopleRoute: WorkspaceHistoryRoute?

    private struct MentionContext: Hashable {
        let route: WorkspaceHistoryRoute?
        let edit: WorkspaceMessageActionTarget?
        let query: String?
        let eligible: Bool
    }

    private var mentionContext: MentionContext {
        .init(route: history?.routeForFiles, edit: history?.editMode?.target,
              query: mentionQuery?.text,
              eligible: isEditing && !isFieldDisabled && !model.isSubmitting &&
                  model.availability == .ready && history?.status == .ready && history?.protectedAvailable == false)
    }
    @State private var showingFormat = false
    @State private var showingPreview = false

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
                if model.quoteTabs.count > 1 {
                    ScrollView(.horizontal) {
                        HStack {
                            ForEach(Array(model.quoteTabs.enumerated()), id: \.element.id) { index, tab in
                                HStack(spacing: 0) {
                                    Button { model.selectQuote(tab.id) } label: {
                                        Text(index + 1, format: .number).padding(8)
                                    }
                                    Button { model.removeQuote(tab.id) } label: {
                                        Image(systemName: "xmark").font(.caption).padding(8)
                                    }.accessibilityLabel("Remove quote")
                                }
                                .background(model.activeQuote == tab.id ? WorkspaceColors.accent.opacity(0.25) : .clear, in: Capsule())
                            }
                        }
                    }
                }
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
        .sheet(isPresented: $showingStickers) {
            if let source = history?.stickerSource {
                WorkspaceStickerPicker(source: source)
            }
        }
        .sheet(isPresented: $showingPoll) {
            if let history {
                WorkspacePollComposer { question, options in try await history.sendPoll(question, options) }
            }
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
        .onChange(of: history?.routeForFiles) { _, _ in
            people = []
            peopleRoute = nil
            selection = NSRange(location: (text() as NSString).length, length: 0)
        }
        .onChange(of: model.replySelection) { _, _ in
            selection = NSRange(location: (text() as NSString).length, length: 0)
        }
        .onChange(of: history?.editMode?.target) { _, target in
            selection = NSRange(location: (text() as NSString).length, length: 0)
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
                    Text(verbatim: model.quoteTabs.first(where: { $0.id == model.activeQuote })?.fragment ?? row?.forwardCard?.text ?? row?.quote?.answer ?? row?.body ?? workspaceLocalized("Original outside the visible history"))
                        .font(.footnote)
                        .foregroundStyle(WorkspaceColors.secondaryText)
                        .lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.plain)
            .disabled(model.availability != .ready)
            Button {
                if let active = model.activeQuote { model.removeQuote(active) }
                else { model.selectReply(nil) }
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
        if history?.supportsPoll == true, history?.editMode == nil {
            Button { showingPoll = true } label: {
                Image(systemName: "chart.bar").frame(width: Metrics.sendHitSize, height: Metrics.sendHitSize)
            }
            .accessibilityLabel("Create poll")
            .disabled(model.isSubmitting)
        }
        if let attachment {
            WorkspaceAttachmentPicker(model: attachment)
                .padding(.bottom, 2)
                .disabled(model.isSubmitting)
        }
        VStack(alignment: .leading, spacing: 4) {
            if showingFormat {
                HStack(spacing: 12) {
                    formatButton("Bold", symbol: "bold", marker: "**")
                    formatButton("Italic", symbol: "italic", marker: "_")
                    formatButton("Strikethrough", symbol: "strikethrough", marker: "~~")
                    formatButton("Code", symbol: "chevron.left.forwardslash.chevron.right", marker: "`")
                    Button { showingPreview.toggle() } label: { Image(systemName: "eye") }
                        .accessibilityLabel("Markdown preview")
                        .accessibilityIdentifier("workspace.composer.preview")
                }
                .buttonStyle(.borderless)
                .disabled(isFieldDisabled || model.isSubmitting)
            }
            if showingPreview {
                Text(previewText)
                    .font(.body)
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .environment(\.openURL, OpenURLAction { _ in .discarded })
                    .accessibilityIdentifier("workspace.composer.markdown-preview")
            }
            if let query = mentionQuery, mentionContext.eligible, peopleRoute == mentionContext.route {
                ForEach(people.filter { query.text.isEmpty || $0.name.localizedCaseInsensitiveContains(query.text) || ($0.email?.localizedCaseInsensitiveContains(query.text) ?? false) }.prefix(5)) { person in
                    Button {
                        guard let link = mobileUserMention(name: person.name, userId: person.id) else { return }
                        replace(query.range, with: link + " ")
                    } label: {
                        Text(verbatim: person.name).frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("workspace.composer.mention-" + person.id)
                }
            }
            ZStack(alignment: .topLeading) {
                if text().isEmpty {
                    Text(history?.editMode == nil ? "Message…" : "Edit message…")
                        .font(.body)
                        .foregroundStyle(WorkspaceColors.secondaryText)
                        .padding(.top, 12)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
                WorkspaceComposerEditor(text: Binding(get: { text() }, set: { updateText($0) }),
                                    selection: $selection,
                                    focused: Binding(get: { isEditing }, set: { isEditing = $0 }),
                                    disabled: isFieldDisabled,
                                    editing: history?.editMode != nil)
            }
            .fixedSize(horizontal: false, vertical: true)
            .frame(minHeight: Metrics.fieldMinHeight)
            .padding(.leading, attachment == nil ? Metrics.horizontalInset : 0)
        }
        .task(id: mentionContext) {
            let context = mentionContext
            guard context.eligible else {
                people = []
                peopleRoute = nil
                return
            }
            guard context.query != nil, let route = context.route,
                  let history, peopleRoute != route else { return }
            let results = try? await history.mentionPeople()
            guard !Task.isCancelled, mentionContext == context, history.routeForFiles == route,
                  history.status == .ready, !history.protectedAvailable,
                  model.availability == .ready, !model.isSubmitting else { return }
            if let results {
                people = results
                peopleRoute = route
            }
        }

        Button {
            showingFormat.toggle()
            if !showingFormat { showingPreview = false }
        } label: {
            Image(systemName: "textformat")
                .frame(width: Metrics.sendHitSize, height: Metrics.sendHitSize)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(isFieldDisabled || model.isSubmitting)
        .accessibilityLabel("Formatting")
        .accessibilityIdentifier("workspace.composer.format")

        if history?.stickerSource != nil {
            Button { showingStickers = true } label: {
                Image(systemName: "square.grid.2x2")
                    .foregroundStyle(WorkspaceColors.secondaryText)
                    .frame(width: Metrics.sendHitSize, height: Metrics.sendHitSize)
            }
            .buttonStyle(.plain)
            .disabled(isFieldDisabled || model.isSubmitting || !model.draft.isEmpty || history?.editMode != nil)
            .accessibilityLabel("Stickers")
        }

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

    /// Разбирает Markdown для локального просмотра без переходов по ссылкам.
    private var previewText: AttributedString {
        (try? AttributedString(markdown: text(), options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)))
            ?? AttributedString(text())
    }

    /// Оборачивает выделение в Markdown и оставляет курсор внутри пустого оформления.
    private func format(_ marker: String) {
        guard let result = WorkspaceComposerTextRanges.formatted(text(), selection: selection, marker: marker) else { return }
        updateText(result.text)
        selection = result.selection
    }

    /// Даёт каждому действию панели доступное имя и идентификатор.
    private func formatButton(_ title: LocalizedStringKey, symbol: String, marker: String) -> some View {
        Button { format(marker) } label: {
            Image(systemName: symbol).frame(minWidth: 32, minHeight: 44)
        }
        .accessibilityLabel(title)
        .accessibilityIdentifier("workspace.composer.format-" + symbol)
    }

    /// Находит запрос перед курсором в координатах UTF-16 системного редактора.
    private var mentionQuery: (text: String, range: NSRange)? {
        WorkspaceComposerTextRanges.mention(text(), selection: selection)
    }

    /// Заменяет выделение без пересчёта индексов Unicode в байты.
    private func replace(_ range: NSRange, with replacement: String) {
        let value = text() as NSString
        guard NSMaxRange(range) <= value.length else { return }
        updateText(value.replacingCharacters(in: range, with: replacement))
        selection = NSRange(location: range.location + (replacement as NSString).length, length: 0)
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

/// Системный редактор передаёт выделение в UTF-16 и сохраняет фокус клавиатуры.
private struct WorkspaceComposerEditor: UIViewRepresentable {
    @Binding var text: String
    @Binding var selection: NSRange
    @Binding var focused: Bool
    var disabled: Bool
    var editing: Bool

    /// Создаёт многострочное поле с системной клавиатурой.
    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.delegate = context.coordinator
        view.backgroundColor = .clear
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.textContainerInset = UIEdgeInsets(top: 12, left: 0, bottom: 12, right: 0)
        view.textContainer.lineFragmentPadding = 0
        view.accessibilityIdentifier = editing ? "workspace.composer.edit" : "workspace.composer.message"
        view.accessibilityLabel = workspaceLocalized(editing ? "Edit message" : "Message")
        return view
    }

    /// Синхронизирует внешние изменения черновика и курсора.
    func updateUIView(_ view: UITextView, context: Context) {
        context.coordinator.parent = self
        if view.text != text { view.text = text }
        if view.selectedRange != selection, NSMaxRange(selection) <= (view.text as NSString).length {
            view.selectedRange = selection
        }
        view.isEditable = !disabled
        if focused && !view.isFirstResponder && !disabled { view.becomeFirstResponder() }
        if !focused && view.isFirstResponder { view.resignFirstResponder() }
    }

    /// Ограничивает высоту поля, оставляя длинный текст прокручиваемым.
    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UITextView, context: Context) -> CGSize? {
        guard let width = proposal.width else { return nil }
        let font = uiView.font ?? .preferredFont(forTextStyle: .body)
        let insets = uiView.textContainerInset
        let singleLine = ceil(font.lineHeight + insets.top + insets.bottom)
        let maximum = ceil(font.lineHeight * 5 + insets.top + insets.bottom)
        guard !text.isEmpty else { return CGSize(width: width, height: singleLine) }
        let measured = uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        return CGSize(width: width, height: min(maximum, max(singleLine, ceil(measured))))
    }

    /// Связывает события UIKit с черновиком SwiftUI.
    func makeCoordinator() -> Coordinator { Coordinator(self) }

    /// Передаёт изменения текста, выделения и фокуса.
    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: WorkspaceComposerEditor
        /// Сохраняет текущую привязку редактора.
        init(_ parent: WorkspaceComposerEditor) { self.parent = parent }
        /// Обновляет черновик после ввода.
        func textViewDidChange(_ textView: UITextView) {
            parent.text = textView.text
            parent.selection = textView.selectedRange
        }
        /// Передаёт диапазон в единицах UTF-16.
        func textViewDidChangeSelection(_ textView: UITextView) { parent.selection = textView.selectedRange }
        /// Сообщает о появлении клавиатуры.
        func textViewDidBeginEditing(_ textView: UITextView) { parent.focused = true }
        /// Сообщает о закрытии клавиатуры.
        func textViewDidEndEditing(_ textView: UITextView) { parent.focused = false }
    }
}

/// Карточка стикера, полученная из каталога Core.
struct WorkspaceSticker: Identifiable, Sendable {
    let id: String
    let title: String
    let favorite: Bool
}

/// Страница каталога с маркером продолжения.
struct WorkspaceStickerPage: Sendable {
    let rows: [WorkspaceSticker]
    let next: String?
}

/// Команды каталога, привязанные к открытой истории.
struct WorkspaceStickerSource: Sendable {
    let route: WorkspaceHistoryRoute
    let page: @Sendable (String, Bool, String?) async throws -> WorkspaceStickerPage
    let image: @Sendable (String) async throws -> Data
    let favorite: @Sendable (String, Bool) async throws -> Void
    let send: @Sendable (String) async throws -> Void
}

/// Показывает изображения только после проверки ссылки в Core.
struct WorkspaceStickerImage: View {
    let id: String
    let source: WorkspaceStickerSource
    @State private var image: UIImage?
    @State private var failed = false
    @State private var loadedKey: ImageKey?

    private struct ImageKey: Equatable {
        let route: WorkspaceHistoryRoute
        let id: String
    }

    var body: some View {
        Group {
            if loadedKey == ImageKey(route: source.route, id: id), let image {
                Image(uiImage: image).resizable().scaledToFit()
            } else if failed {
                Image(systemName: "photo.badge.exclamationmark")
                    .foregroundStyle(WorkspaceColors.secondaryText)
            } else {
                ProgressView()
            }
        }
        .task(id: ImageKey(route: source.route, id: id)) {
            loadedKey = nil
            image = nil
            failed = false
            if let bytes = try? await source.image(id), !Task.isCancelled {
                image = UIImage(data: bytes)
                loadedKey = ImageKey(route: source.route, id: id)
            }
            if !Task.isCancelled { failed = image == nil }
        }
    }
}

/// Выбирает стикер из каталога или избранного и отправляет его в открытую тему.
private struct WorkspaceStickerPicker: View {
    let source: WorkspaceStickerSource
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var favorite = false
    @State private var rows: [WorkspaceSticker] = []
    @State private var next: String?
    @State private var failed = false
    @State private var sending = false

    private struct Filter: Equatable {
        let query: String
        let favorite: Bool
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 85))]) {
                    ForEach(rows) { row in
                        Button {
                            guard !sending else { return }
                            sending = true
                            Task {
                                do {
                                    try await source.send(row.id)
                                    dismiss()
                                } catch {
                                    failed = true
                                }
                                sending = false
                            }
                        } label: {
                            WorkspaceStickerImage(id: row.id, source: source)
                                .frame(width: 80, height: 80)
                        }
                        .accessibilityLabel(Text(verbatim: row.title))
                        .contextMenu {
                            Button {
                                Task {
                                    do {
                                        try await source.favorite(row.id, !row.favorite)
                                        await load(marker: nil)
                                    } catch { failed = true }
                                }
                            } label: {
                                Label(row.favorite ? "Remove from favorites" : "Add to favorites",
                                      systemImage: row.favorite ? "star.slash" : "star")
                            }
                        }
                        .disabled(sending)
                    }
                }
                if let next {
                    Button("Load more") { Task { await load(marker: next) } }
                }
                if failed {
                    Button("Try again") { Task { await load(marker: nil) } }
                }
            }
            .searchable(text: $query)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .primaryAction) {
                    Button { favorite.toggle() } label: {
                        Image(systemName: favorite ? "star.fill" : "star")
                    }.accessibilityLabel("Favorites")
                }
            }
            .navigationTitle("Stickers")
            .task(id: Filter(query: query, favorite: favorite)) { await load(marker: nil) }
        }
    }

    /// Загружает страницу и отбрасывает ответ старого поиска.
    @MainActor private func load(marker: String?) async {
        let filter = Filter(query: query, favorite: favorite)
        do {
            let page = try await source.page(filter.query, filter.favorite, marker)
            guard !Task.isCancelled, filter == Filter(query: query, favorite: favorite) else { return }
            rows = marker == nil ? page.rows : rows + page.rows
            next = page.next
            failed = false
        } catch {
            if !Task.isCancelled { failed = true }
        }
    }
}

/// Читает только отдельную ссылку с UUID каталога.
func workspaceStickerID(_ text: String) -> String? {
    let value = text.trimmingCharacters(in: .whitespacesAndNewlines)
    let prefix = "![sticker](urn:sticker:"
    guard value.lowercased().hasPrefix(prefix), value.hasSuffix(")") else { return nil }
    let id = String(value.dropFirst(prefix.count).dropLast())
    guard let uuid = UUID(uuidString: id), uuid.uuidString.lowercased() == id.lowercased() else { return nil }
    return uuid.uuidString
}

/// Форма простого опроса в выбранной теме.
private struct WorkspacePollComposer: View {
    let send: (String, [String]) async throws -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var question = ""
    @State private var options = ["", ""]
    @State private var busy = false
    @State private var failed = false

    var body: some View {
        NavigationStack {
            Form {
                TextField("Question", text: $question)
                ForEach(options.indices, id: \.self) { index in
                    TextField("Option", text: $options[index])
                }
                if options.count < 20 {
                    Button("Add option") { options.append("") }
                }
            }
            .disabled(busy)
            .navigationTitle("Create poll")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Send") {
                        Task {
                            busy = true
                            defer { busy = false }
                            do { try await send(question, options); dismiss() }
                            catch { failed = true }
                        }
                    }
                    .disabled(busy || question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        || options.filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }.count < 2)
                }
            }
            .alert("Couldn’t send poll", isPresented: $failed) { Button("OK", role: .cancel) {} }
            .interactiveDismissDisabled(busy)
        }
    }
}
