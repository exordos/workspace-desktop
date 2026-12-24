import SwiftUI
import PhotosUI
import UniformTypeIdentifiers
import UIKit

/// Начало редактирования письма в исходном ящике.
enum WorkspaceMailComposeEntry {
    case new
    case draft(id: String)
    case reply(MobileMailMessageRef, MobileMailReplyMode)
    case copy(form: WorkspaceMailForm)
}

/// Управляет редакцией формы, сохранением и отправкой в одном сеансе.
@MainActor
final class WorkspaceMailComposerModel: ObservableObject {
    @Published var fields = WorkspaceMailComposeFields() { didSet { if fields != oldValue { scheduleSave() } } }
    @Published var mailbox: String
    @Published var inputs: [RecipientKind: String] = [:] { didSet { if inputs != oldValue { scheduleSave() } } }
    @Published var showCopies = false
    @Published private(set) var busy = false
    @Published private(set) var loading = false
    @Published private(set) var error: String?
    @Published private(set) var uncertain = false
    @Published private(set) var conflict = false
    @Published private(set) var saved: WorkspaceMailComposeFields?
    @Published private(set) var uploading = false
    @Published private(set) var uploadFailed = false
    @Published var attachments: [Attachment] = []
    private(set) var id = UUID().uuidString
    private let source: WorkspaceMailComposerSource
    private let entry: WorkspaceMailComposeEntry
    private var saveTask: Task<Void, Never>?
    private var initialized = false
    @Published private var saving = false

    /// Имя и ссылка загруженного файла.
    struct Attachment: Identifiable {
        let id: String
        let name: String
        let size: Int?
    }

    /// Привязывает форму к выбранному ящику.
    init(source: WorkspaceMailComposerSource, mailbox: String, entry: WorkspaceMailComposeEntry) {
        self.source = source
        self.mailbox = mailbox
        self.entry = entry
    }

    /// Загружает исходный черновик или ответ при открытии.
    func initialize() async {
        guard !initialized, !loading else { return }
        loading = true
        defer { loading = false }
        do {
            switch entry {
            case .new: break
            case let .copy(form): fields.form = form
            case let .draft(id):
                let draft = try await source.load(mailbox, id)
                self.id = draft.id
                fields = draft.fields
                saved = draft.fields
            case let .reply(message, mode):
                fields = try await source.reply(message, mailbox, mode)
            }
            attachments = fields.attachmentUrns.map { .init(id: $0, name: $0, size: nil) }
            showCopies = !fields.form.cc.isEmpty || !fields.form.bcc.isEmpty
            error = nil
            initialized = true
        } catch {
            self.error = "mail.compose.loadError"
        }
    }

    /// Возвращает адреса выбранного поля.
    func recipients(_ kind: RecipientKind) -> [String] {
        switch kind {
        case .to: fields.form.to
        case .cc: fields.form.cc
        case .bcc: fields.form.bcc
        }
    }

    /// Добавляет адреса из ввода и убирает повторы.
    func commit(_ kind: RecipientKind) {
        let items = (inputs[kind] ?? "").split(whereSeparator: { ",;\n".contains($0) }).map {
            $0.trimmingCharacters(in: .whitespacesAndNewlines)
        }.filter { !$0.isEmpty }
        for item in items where !recipients(kind).contains(where: { $0.caseInsensitiveCompare(item) == .orderedSame }) {
            switch kind {
            case .to: fields.form.to.append(item)
            case .cc: fields.form.cc.append(item)
            case .bcc: fields.form.bcc.append(item)
            }
        }
        inputs[kind] = ""
    }

    /// Удаляет адрес из выбранного поля.
    func remove(_ address: String, kind: RecipientKind) {
        switch kind {
        case .to: fields.form.to.removeAll { $0 == address }
        case .cc: fields.form.cc.removeAll { $0 == address }
        case .bcc: fields.form.bcc.removeAll { $0 == address }
        }
    }

    /// Завершает ввод адресов перед отправкой или закрытием.
    func commitAll() { for kind in RecipientKind.allCases { commit(kind) } }

    /// Есть ли данные, которые стоит сохранить при закрытии.
    var hasContent: Bool {
        !fields.form.to.isEmpty || !fields.form.cc.isEmpty || !fields.form.bcc.isEmpty ||
        !fields.form.subject.isEmpty || !fields.form.body.isEmpty || !fields.attachmentUrns.isEmpty ||
        inputs.values.contains { !$0.isEmpty }
    }

    /// Проверяет доступность отправки до обращения к ядру.
    var canSend: Bool {
        initialized && !busy && !uploading && !uploadFailed && !saving && !uncertain && !conflict && !mailbox.isEmpty &&
        (!fields.form.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty) &&
        (!fields.form.to.isEmpty || !fields.form.cc.isEmpty || !fields.form.bcc.isEmpty ||
         inputs.values.contains { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty })
    }

    /// Откладывает запись до паузы во вводе.
    private func scheduleSave() {
        guard initialized, !busy, !uncertain, !conflict else { return }
        saveTask?.cancel()
        saveTask = Task { [weak self] in
            do { try await Task.sleep(nanoseconds: 800_000_000) } catch { return }
            guard let self, !Task.isCancelled else { return }
            self.saveTask = nil
            await self.save()
        }
    }

    /// Сохраняет редакцию с проверкой предыдущей версии на сервере.
    @discardableResult
    func save() async -> Bool {
        while saving {
            do { try await Task.sleep(nanoseconds: 50_000_000) } catch { return false }
        }
        guard initialized, !uncertain, !conflict, !mailbox.isEmpty else { return false }
        let current = snapshot()
        let hasFields = !current.form.to.isEmpty || !current.form.cc.isEmpty || !current.form.bcc.isEmpty ||
            !current.form.subject.isEmpty || !current.form.body.isEmpty || !current.attachmentUrns.isEmpty
        if current == saved || (saved == nil && !hasFields) { return true }
        saving = true
        defer {
            saving = false
            var previous = current
            previous.revision = fields.revision
            if snapshot() != previous { scheduleSave() }
        }
        do {
            let draft = try await source.save(mailbox, id, current, saved)
            saved = draft.fields
            fields.revision = draft.fields.revision
            error = nil
            return true
        } catch {
            if let mailError = error as? MobileMailError, case .Uncertain = mailError {
                uncertain = true
                self.error = "mail.compose.saveUncertain"
            } else if markConflict(error) {
                return false
            } else {
                self.error = "mail.compose.saveError"
            }
            return false
        }
    }

    /// Собирает снимок ввода без изменения текста и фокуса полей.
    private func snapshot() -> WorkspaceMailComposeFields {
        var result = fields
        for kind in RecipientKind.allCases {
            let items = (inputs[kind] ?? "").split(whereSeparator: { ",;\n".contains($0) }).map {
                $0.trimmingCharacters(in: .whitespacesAndNewlines)
            }.filter { !$0.isEmpty }
            for item in items {
                switch kind {
                case .to:
                    if !result.form.to.contains(where: { $0.caseInsensitiveCompare(item) == .orderedSame }) { result.form.to.append(item) }
                case .cc:
                    if !result.form.cc.contains(where: { $0.caseInsensitiveCompare(item) == .orderedSame }) { result.form.cc.append(item) }
                case .bcc:
                    if !result.form.bcc.contains(where: { $0.caseInsensitiveCompare(item) == .orderedSame }) { result.form.bcc.append(item) }
                }
            }
        }
        return result
    }

    /// Сохраняет редакцию и отправляет её один раз.
    func send() async -> Bool {
        guard canSend else { return false }
        commitAll()
        saveTask?.cancel()
        busy = true
        defer { busy = false }
        guard await save(), let saved, saved == snapshot() else { return false }
        do {
            try await source.send(mailbox, id, saved)
            error = nil
            return true
        } catch {
            if let mailError = error as? MobileMailError, case .Uncertain = mailError {
                uncertain = true
                self.error = "mail.compose.uncertain"
            } else if !markConflict(error) {
                self.error = "mail.compose.sendError"
            }
            return false
        }
    }

    /// Загружает файл в выбранный ящик до добавления ссылки.
    func addFile(name: String, bytes: Data) async {
        guard !uploading, !busy, !mailbox.isEmpty else { return }
        uploading = true
        defer { uploading = false }
        do {
            let urn = try await source.upload(mailbox, name, bytes)
            fields.attachmentUrns.append(urn)
            attachments.append(.init(id: urn, name: name, size: bytes.count))
            if !uploadFailed { error = nil }
        } catch {
            reportUploadError()
        }
    }

    /// Удаляет ссылку из письма.
    func removeFile(_ id: String) {
        fields.attachmentUrns.removeAll { $0 == id }
        attachments.removeAll { $0.id == id }
    }

    /// Завершает текущую запись и безопасно закрывает или удаляет черновик.
    func finish(discard: Bool) async -> Bool {
        guard !busy, !uploading else { return false }
        busy = true
        saveTask?.cancel()
        defer { busy = false }
        while saving {
            do { try await Task.sleep(nanoseconds: 50_000_000) } catch { return false }
        }
        // При неизвестном результате сохранения оставляем форму открытой для выбора выхода.
        if uncertain || conflict { return discard }
        if !discard { return await save() }
        guard let saved else { return true }
        do {
            try await source.delete(mailbox, id, saved)
            return true
        } catch {
            if !markConflict(error) { self.error = "mail.compose.saveError" }
            return false
        }
    }

    /// Отмечает изменение или удаление черновика другим клиентом.
    private func markConflict(_ error: any Error) -> Bool {
        guard let mailError = error as? MobileMailError else { return false }
        switch mailError {
        case .Conflict, .NotFound:
            conflict = true
            self.error = "mail.compose.conflict"
            return true
        default:
            return false
        }
    }

    /// Сохраняет локальную редакцию под новым UUID, не трогая исходный черновик.
    func saveAsNew() async -> Bool {
        guard conflict, !busy, !saving, !uploading else { return false }
        busy = true
        defer { busy = false }
        id = UUID().uuidString
        saved = nil
        fields.revision = nil
        conflict = false
        error = nil
        return await save()
    }

    /// Показывает ошибку чтения выбранных файлов.
    func reportUploadError() {
        uploadFailed = true
        error = "mail.compose.uploadError"
    }

    /// Разрешает отправку после явного подтверждения отсутствующих файлов.
    func acknowledgeUploadError() {
        uploadFailed = false
        error = nil
    }

    /// Убирает отложенную запись при закрытии экрана.
    func stop() { saveTask?.cancel() }

    /// Ящик можно менять до первой записи и загрузки файла.
    var canChangeMailbox: Bool {
        saved == nil && fields.attachmentUrns.isEmpty && !uploading && !busy && !saving
    }
}

/// Поля адресатов письма.
enum RecipientKind: CaseIterable {
    case to, cc, bcc
}

/// Экран письма с адресатами, файлами и редактором текста.
struct WorkspaceMailComposer: View {
    @StateObject private var model: WorkspaceMailComposerModel
    let senders: [WorkspaceMailSender]
    let onClose: () -> Void
    @State private var importing = false
    @State private var selectingPhoto = false
    @State private var photoItem: PhotosPickerItem?
    @State private var processingFiles = false
    @State private var closing = false
    @State private var deleting = false
    @State private var selection = NSRange(location: 0, length: 0)
    @State private var focus: RecipientKind?
    @FocusState private var recipientFocus: RecipientKind?

    /// Открывает форму в указанном ящике.
    init(source: WorkspaceMailComposerSource, senders: [WorkspaceMailSender], mailbox: String,
         entry: WorkspaceMailComposeEntry, onClose: @escaping () -> Void) {
        _model = StateObject(wrappedValue: WorkspaceMailComposerModel(source: source, mailbox: mailbox, entry: entry))
        self.senders = senders
        self.onClose = onClose
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            if model.loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if model.error == "mail.compose.loadError" {
                VStack(spacing: 12) {
                    Text(loc("mail.compose.loadError"))
                    Button(loc("mail.compose.retry")) { Task { await model.initialize() } }
                }.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        if senders.count > 1 { senderPicker }
                        recipient(.to, title: "mail.compose.to")
                        if model.showCopies {
                            recipient(.cc, title: "mail.compose.cc")
                            recipient(.bcc, title: "mail.compose.bcc")
                        }
                        line
                        TextField(loc("mail.compose.subject"), text: $model.fields.form.subject, axis: .vertical)
                            .font(.system(size: 16)).padding(.vertical, 1)
                        line
                        Button {
                            withAnimation { model.showCopies.toggle() }
                        } label: {
                            Text(loc("mail.compose.copies")).font(.system(size: 14))
                                .foregroundStyle(.secondary)
                        }
                        line
                        actions
                        if !model.attachments.isEmpty { files }
                        line
                        MailComposeTextEditor(text: $model.fields.form.body, selection: $selection,
                                              placeholder: loc("mail.compose.body"))
                            .frame(minHeight: 220, alignment: .top)
                        if let error = model.error {
                            Text(loc(error)).font(.footnote).foregroundStyle(.red)
                        }
                        if model.uploadFailed {
                            Text(loc("mail.compose.uploadError")).font(.footnote).foregroundStyle(.red)
                            Button(loc("mail.compose.continueWithoutFiles")) { model.acknowledgeUploadError() }
                                .font(.footnote)
                        }
                    }
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .disabled(model.uncertain || model.conflict)
                if model.conflict {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(loc("mail.compose.conflict")).font(.footnote).foregroundStyle(.red)
                        Button(loc("mail.compose.saveAsNew")) {
                            Task { if await model.saveAsNew() { model.stop(); onClose() } }
                        }
                        Button(loc("mail.compose.closeWithoutDeleting")) { model.stop(); onClose() }
                    }.frame(maxWidth: .infinity, alignment: .leading).padding(12)
                } else {
                    formatBar
                }
            }
        }
        .disabled(model.busy || model.uploading || processingFiles)
        .background(WorkspaceColors.background.ignoresSafeArea())
        .task { await model.initialize() }
        .interactiveDismissDisabled()
        .confirmationDialog(loc("mail.compose.closeTitle"), isPresented: $closing, titleVisibility: .visible) {
            Button(loc("mail.compose.save")) { Task { await close() } }
            Button(loc("mail.compose.discard"), role: .destructive) { deleting = true }
            Button(loc("mail.compose.cancel"), role: .cancel) {}
        }
        .confirmationDialog(loc("mail.compose.discardTitle"), isPresented: $deleting, titleVisibility: .visible) {
            Button(loc("mail.compose.discard"), role: .destructive) { Task { await discard() } }
            Button(loc("mail.compose.cancel"), role: .cancel) {}
        }
        .photosPicker(isPresented: $selectingPhoto, selection: $photoItem, matching: .images)
        .onChange(of: photoItem) { _, item in
            guard let item else { return }
            processingFiles = true
            Task {
                defer { processingFiles = false; photoItem = nil }
                do {
                    guard let photo = try await item.loadTransferable(type: MailPickedImage.self) else {
                        model.reportUploadError()
                        return
                    }
                    defer { try? FileManager.default.removeItem(at: photo.url) }
                    let data = try await Task.detached { try Data(contentsOf: photo.url) }.value
                    await model.addFile(name: photo.name, bytes: data)
                } catch {
                    model.reportUploadError()
                }
            }
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            guard case let .success(urls) = result else { return }
            processingFiles = true
            Task {
                var failed = false
                for url in urls {
                    let result = await Task.detached { () -> Data? in
                        let accessed = url.startAccessingSecurityScopedResource()
                        defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize,
                              size <= 49 * 1024 * 1024 else { return nil }
                        return try? Data(contentsOf: url)
                    }.value
                    guard let bytes = result else { failed = true; continue }
                    await model.addFile(name: url.lastPathComponent, bytes: bytes)
                    if model.error != nil { failed = true }
                }
                if failed { model.reportUploadError() }
                processingFiles = false
            }
        }
    }

    private var header: some View {
        HStack {
            Button(loc("mail.compose.cancel")) {
                if model.uncertain || model.conflict { model.stop(); onClose(); return }
                if model.hasContent || model.saved != nil { closing = true }
                else { Task { if await model.finish(discard: true) { model.stop(); onClose() } } }
            }
            .foregroundStyle(.secondary)
            Spacer(minLength: 4)
            Text(loc("mail.compose.title")).font(.system(size: 16, weight: .medium))
            Spacer(minLength: 4)
            Button(loc("mail.compose.send")) {
                Task { if await model.send() { model.stop(); onClose() } }
            }
            .foregroundStyle(Color(red: 1, green: 0.52, blue: 0.22))
            .disabled(!model.canSend)
        }
        .font(.system(size: 14, weight: .medium))
        .padding(.horizontal, 12).frame(height: 56)
    }

    private var senderPicker: some View {
        Picker(loc("mail.compose.from"), selection: $model.mailbox) {
            ForEach(senders) { sender in Text(sender.address).tag(sender.id) }
        }
        .font(.system(size: 14))
        .disabled(!model.canChangeMailbox)
    }

    private var line: some View { Rectangle().fill(Color.secondary.opacity(0.23)).frame(height: 0.5) }

    /// Показывает адреса в виде чипов и принимает новые адреса.
    private func recipient(_ kind: RecipientKind, title: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(loc(title)).font(.system(size: 12)).foregroundStyle(.secondary)
            TextField(loc("mail.compose.address"), text: Binding(
                get: { model.inputs[kind] ?? "" }, set: { value in
                    model.inputs[kind] = value
                    if value.contains(",") || value.contains(";") { model.commit(kind) }
                }
            ))
            .font(.system(size: 14)).textInputAutocapitalization(.never).autocorrectionDisabled()
            .keyboardType(.emailAddress).submitLabel(.done).focused($recipientFocus, equals: kind)
            .onSubmit { model.commit(kind) }
            .padding(.horizontal, 8).frame(height: 40)
            .background(Color.secondary.opacity(0.11), in: RoundedRectangle(cornerRadius: 8))
            if !model.recipients(kind).isEmpty {
                MailRecipientFlow {
                        ForEach(model.recipients(kind), id: \.self) { address in
                            HStack(spacing: 8) {
                                Text(String(address.prefix(1)).uppercased())
                                    .font(.system(size: 13)).frame(width: 24, height: 24)
                                    .background(Color(red: 0.29, green: 0.60, blue: 0.90), in: Circle())
                                Text(address).font(.system(size: 12)).lineLimit(1)
                                Button { model.remove(address, kind: kind) } label: {
                                    Image(systemName: "xmark").font(.system(size: 11)).foregroundStyle(.secondary)
                                }
                            }
                            .padding(4).padding(.trailing, 4)
                            .background(Color.secondary.opacity(0.11), in: Capsule())
                        }
                }
            }
        }
    }

    private var actions: some View {
        HStack(spacing: 18) {
            Button { importing = true } label: { Image(systemName: "paperclip") }
                .accessibilityLabel(loc("mail.compose.attach"))
            Button { model.showCopies.toggle() } label: { Image(systemName: "at") }
                .accessibilityLabel(loc("mail.compose.copies"))
            Button { selectingPhoto = true } label: { Image(systemName: "photo") }
                .accessibilityLabel(loc("mail.compose.attach"))
        }
        .font(.system(size: 20)).foregroundStyle(.secondary)
    }

    private var files: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(model.attachments) { file in
                    HStack(spacing: 8) {
                        Image(systemName: "doc.text").frame(width: 40, height: 40)
                            .background(Color.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                        VStack(alignment: .leading, spacing: 2) {
                            Text(file.name).font(.system(size: 12)).lineLimit(1)
                            if let size = file.size {
                                Text(ByteCountFormatter.string(fromByteCount: Int64(size), countStyle: .file))
                                    .font(.system(size: 11)).foregroundStyle(.secondary)
                            }
                        }
                        Spacer(minLength: 0)
                        Button { model.removeFile(file.id) } label: {
                            Image(systemName: "xmark").foregroundStyle(.secondary)
                        }
                    }
                    .padding(8).frame(width: 240, height: 56)
                    .background(Color.secondary.opacity(0.11), in: RoundedRectangle(cornerRadius: 8))
                }
            }
        }
    }

    private var formatBar: some View {
        // Core принимает обычный текст. Панель показывает доступные в макете инструменты.
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 18) {
                ForEach(MailTextFormat.allCases) { format in
                    Button {} label: {
                        Image(systemName: format.icon).font(.system(size: 15))
                            .accessibilityLabel(loc(format.title))
                    }
                    .disabled(true)
                    .accessibilityHint(loc("mail.compose.formatUnavailable"))
                }
            }
            .padding(.horizontal, 12).frame(height: 40)
        }
        .foregroundStyle(.secondary)
        .background(Color.secondary.opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
        .padding(.horizontal, 12).padding(.vertical, 8)
    }

    /// Сохраняет последние изменения перед выходом.
    private func close() async {
        if await model.finish(discard: false) { model.stop(); onClose() }
    }

    /// Удаляет подтверждённый черновик после завершения автосохранения.
    private func discard() async {
        if await model.finish(discard: true) { model.stop(); onClose() }
    }
}

/// Строки композера из отдельного каталога.
private func loc(_ key: String) -> String {
    NSLocalizedString(key, tableName: "MailCompose", comment: "")
}

/// Команды разметки текста, поддерживаемые почтовым Markdown.
private enum MailTextFormat: String, CaseIterable, Identifiable {
    case bold, italic, strike, code, heading, bullets, numbers, quote, link
    var id: Self { self }

    var icon: String {
        switch self {
        case .bold: "bold"
        case .italic: "italic"
        case .strike: "strikethrough"
        case .code: "chevron.left.forwardslash.chevron.right"
        case .heading: "textformat.size"
        case .bullets: "list.bullet"
        case .numbers: "list.number"
        case .quote: "text.quote"
        case .link: "link"
        }
    }

    var title: String { "mail.compose.format.\(rawValue)" }


}

/// Редактор сохраняет выделение при работе с панелью форматирования.
private struct MailComposeTextEditor: UIViewRepresentable {
    @Binding var text: String
    @Binding var selection: NSRange
    let placeholder: String

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.delegate = context.coordinator
        view.font = .systemFont(ofSize: 16)
        view.backgroundColor = .clear
        view.textColor = .label
        view.textContainerInset = .zero
        view.textContainer.lineFragmentPadding = 0
        view.isScrollEnabled = false
        view.text = text
        view.accessibilityLabel = placeholder
        let label = UILabel()
        label.text = placeholder
        label.textColor = .secondaryLabel
        label.font = .systemFont(ofSize: 16)
        label.tag = 1049
        label.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(label)
        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            label.topAnchor.constraint(equalTo: view.topAnchor),
        ])
        label.isHidden = !text.isEmpty
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        context.coordinator.parent = self
        if view.text != text { view.text = text }
        if view.selectedRange != selection, NSMaxRange(selection) <= (view.text as NSString).length {
            view.selectedRange = selection
        }
        view.viewWithTag(1049)?.isHidden = !text.isEmpty
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: MailComposeTextEditor
        init(_ parent: MailComposeTextEditor) { self.parent = parent }

        func textViewDidChange(_ textView: UITextView) {
            parent.text = textView.text
            parent.selection = textView.selectedRange
        }

        func textViewDidChangeSelection(_ textView: UITextView) {
            parent.selection = textView.selectedRange
        }
    }
}

/// Переносит чипы на следующую строку при нехватке места.
private struct MailRecipientFlow: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        arrange(width: proposal.width ?? .greatestFiniteMagnitude, subviews: subviews).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let layout = arrange(width: bounds.width, subviews: subviews)
        for (index, point) in layout.points.enumerated() {
            subviews[index].place(at: CGPoint(x: bounds.minX + point.x, y: bounds.minY + point.y),
                                  proposal: .unspecified)
        }
    }

    /// Вычисляет позиции элементов с учётом доступной ширины.
    private func arrange(width: CGFloat, subviews: Subviews) -> (size: CGSize, points: [CGPoint]) {
        var x: CGFloat = 0
        var y: CGFloat = 0
        var rowHeight: CGFloat = 0
        var usedWidth: CGFloat = 0
        var points: [CGPoint] = []
        for view in subviews {
            let size = view.sizeThatFits(.unspecified)
            if x > 0 && x + size.width > width {
                x = 0
                y += rowHeight + spacing
                rowHeight = 0
            }
            points.append(CGPoint(x: x, y: y))
            usedWidth = max(usedWidth, x + size.width)
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
        }
        return (CGSize(width: usedWidth, height: y + rowHeight), points)
    }
}

/// Копия выбранной фотографии с ограничением размера перед чтением в память.
private struct MailPickedImage: Transferable {
    let url: URL
    let name: String

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { received in
            let values = try received.file.resourceValues(forKeys: [.fileSizeKey])
            guard let size = values.fileSize, size <= 49 * 1024 * 1024 else {
                throw CocoaError(.fileReadTooLarge)
            }
            let name = received.file.lastPathComponent
            let destination = FileManager.default.temporaryDirectory
                .appendingPathComponent(UUID().uuidString)
                .appendingPathExtension(received.file.pathExtension)
            try FileManager.default.copyItem(at: received.file, to: destination)
            return MailPickedImage(url: destination, name: name)
        }
    }
}
