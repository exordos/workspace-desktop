import SwiftUI
import WebKit

/// Корень почты использует стек оболочки и меняет модель вместе с сеансом.
struct WorkspaceMailScreen: View {
    let scopeID: WorkspaceSignedInScope.ID
    let source: WorkspaceMailSource

    var body: some View {
        WorkspaceMailInboxScreen(scopeID: scopeID, source: source)
            .id(scopeID)
    }
}

/// Значение в пути не содержит адресов, темы, текста или ссылки ядра.
private struct WorkspaceMailRoute: Hashable {
    let id: String
}

private struct WorkspaceMailInboxScreen: View {
    let source: WorkspaceMailSource
    @State private var showWorkspace = false
    @State private var model: WorkspaceMailModel

    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceMailSource) {
        self.source = source
        _model = State(initialValue: WorkspaceMailModel(scopeID: scopeID, source: source))
    }

    var body: some View {
        let inboxAttempt = model.inboxAttempt
        let pageAttempt = model.pageAttempt
        Group {
            switch model.status {
            case .loading:
                status(.loading(title: workspaceLocalized("Loading mail")))
            case .unconfigured:
                status(.empty(
                    title: workspaceLocalized("Mail account isn’t set up"),
                    message: workspaceLocalized("Connect a mail account in Workspace to see your inbox.")
                ))
            case .denied:
                status(.empty(title: workspaceLocalized("Mail access is unavailable"), message: nil))
            case .failed:
                status(.error(
                    title: workspaceLocalized("Couldn’t load mail"),
                    message: nil,
                    retryTitle: workspaceLocalized("Try again"),
                    retry: model.retryInbox
                ))
            case .ready where model.rows.isEmpty && !model.hasMore:
                status(.empty(title: workspaceLocalized("Inbox is empty"), message: nil))
            case .ready:
                rows
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .workspaceNavigationTitle("Inbox")
        .toolbar {
            if source.compose != nil {
                Button(workspaceLocalized("Outbox")) { showWorkspace = true }
            }
        }
        .sheet(isPresented: $showWorkspace) {
            if let compose = source.compose { WorkspaceMailWorkspace(source: compose) }
        }
        .navigationBarTitleDisplayMode(.inline)
        .navigationDestination(for: WorkspaceMailRoute.self) { route in
            if let row = model.rows.first(where: { $0.id == route.id }) {
                WorkspaceMailReader(row: row)
            } else {
                status(.empty(title: workspaceLocalized("Message unavailable"), message: nil))
            }
        }
        .task(id: inboxAttempt) { await model.loadInbox(attempt: inboxAttempt) }
        .task(id: pageAttempt) {
            if let pageAttempt { await model.loadNextPage(attempt: pageAttempt) }
        }
    }

    /// Отдельный заголовок даты не меняет порядок строк из ядра.
    private var rows: some View {
        let calendar = Calendar.current
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(Array(model.rows.enumerated()), id: \.element.id) { index, row in
                    let previous = index > 0 ? model.rows[index - 1].date : nil
                    if let day = row.date, previous.map({ !calendar.isDate($0, inSameDayAs: day) }) ?? true {
                        dayTitle(day, calendar: calendar)
                            .font(WorkspaceType.label)
                            .foregroundStyle(WorkspaceColors.secondaryText)
                            .accessibilityAddTraits(.isHeader)
                            .padding(.top, 12)
                            .padding(.bottom, 8)
                    }
                    NavigationLink(value: WorkspaceMailRoute(id: row.id)) {
                        WorkspaceMailRowView(row: row)
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("workspace.mail.message-row")
                    Divider()
                }
                paging
            }
            .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
        }
        .accessibilityIdentifier("workspace.mail.inbox")
    }

    /// В ближайших группах сохраняет подписи «Сегодня» и «Вчера» из макета.
    private func dayTitle(_ date: Date, calendar: Calendar) -> Text {
        if calendar.isDateInToday(date) { return Text("Today") }
        if calendar.isDateInYesterday(date) { return Text("Yesterday") }
        return Text(date, format: .dateTime.day().month().year())
    }

    @ViewBuilder
    private var paging: some View {
        switch model.paging {
        case .idle where model.hasMore:
            Button("Load more mail", action: model.requestNextPage)
                .frame(maxWidth: .infinity, minHeight: 44)
        case .loading:
            WorkspaceScreenStatus(state: .loading(title: workspaceLocalized("Loading more mail")))
        case .failed:
            WorkspaceScreenStatus(state: .error(
                title: workspaceLocalized("Couldn’t load more mail"),
                message: nil,
                retryTitle: workspaceLocalized("Try again"),
                retry: model.requestNextPage
            ))
        case .idle:
            EmptyView()
        }
    }

    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct WorkspaceMailRowView: View {
    let row: WorkspaceMailRow

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(spacing: 4) {
                Image(systemName: "person.crop.circle.fill")
                    .font(.title2)
                    .foregroundStyle(WorkspaceColors.secondaryText)
                if !row.isRead {
                    Circle()
                        .fill(WorkspaceColors.error)
                        .frame(width: 6, height: 6)
                }
            }
            .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: row.from)
                    .font(.subheadline.weight(row.isRead ? .regular : .semibold))
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .lineLimit(1)
                Text(verbatim: workspaceMailSubject(row.subject))
                    .font(WorkspaceType.body)
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .lineLimit(2)
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    if let preview = row.preview, !preview.isEmpty {
                        Text(verbatim: preview)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 0)
                    if let date = row.date {
                        Text(date, style: .time)
                            .fixedSize()
                    }
                }
                .font(WorkspaceType.caption)
                .foregroundStyle(WorkspaceColors.secondaryText)
            }
        }
        .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Chat.rowMinHeight, alignment: .leading)
        .padding(.vertical, 8)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityValue(row.isRead ? Text(verbatim: "") : Text("Unread"))
    }
}

private struct WorkspaceMailReader: View {
    let row: WorkspaceMailRow
    @State private var lifecycle = WorkspaceScreenLifecycle<String, WorkspaceMailDetail>()

    var body: some View {
        Group {
            switch lifecycle.phase {
            case .empty, .loading:
                status(.loading(title: workspaceLocalized("Loading message")))
            case let .ready(detail):
                content(detail)
            case let .error(error):
                status(failure(error))
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .workspaceNavigationTitle("Message")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            lifecycle.start(for: row.id) { try await row.loadDetail() }
        }
        .onDisappear {
            lifecycle.stop(for: row.id)
        }
    }

    /// Письмо и адреса отображаются как обычный текст, без обработки разметки.
    private func content(_ detail: WorkspaceMailDetail) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text(verbatim: workspaceMailSubject(detail.subject))
                    .font(.title3.weight(.semibold))
                    .accessibilityAddTraits(.isHeader)
                VStack(alignment: .leading, spacing: 4) {
                    Text(verbatim: detail.from)
                        .font(.headline)
                    if !detail.to.isEmpty {
                        Text("To: \(detail.to.formatted(.list(type: .and).locale(WorkspaceLocalization.shared.locale)))")
                    }
                    if !detail.cc.isEmpty {
                        Text("Cc: \(detail.cc.formatted(.list(type: .and).locale(WorkspaceLocalization.shared.locale)))")
                    }
                    if let date = detail.date {
                        Text(date, format: .dateTime.day().month().year().hour().minute())
                    }
                }
                .font(WorkspaceType.caption)
                .foregroundStyle(WorkspaceColors.secondaryText)
                .accessibilityElement(children: .combine)
                Divider()
                if let html = detail.safeHTML {
                    WorkspaceMailImageHTMLView(
                        document: html, references: detail.imageRefs,
                        loadRemote: detail.loadRemoteImage ?? { await WorkspaceMailRemoteImages.load($0) }
                    )
                        .id(row.id)
                        .accessibilityIdentifier("workspace.mail.message-html")
                } else if let body = detail.body, !body.isEmpty {
                    Text(verbatim: body)
                        .font(.body)
                        .textSelection(.enabled)
                        .accessibilityIdentifier("workspace.mail.message-body")
                } else {
                    Text("No plain text available")
                        .font(WorkspaceType.body)
                        .foregroundStyle(WorkspaceColors.secondaryText)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(WorkspaceMetrics.Auth.horizontalInset)
        }
    }

    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// Повтор доступен при временном сбое чтения текущего письма.
    private func failure(_ error: any Error) -> WorkspaceScreenStatus.State {
        switch error as? WorkspaceMailSourceError {
        case .denied, .staleSession, .notFound:
            .empty(title: workspaceLocalized("Message unavailable"), message: nil)
        case .unavailable, nil:
            .error(
                title: workspaceLocalized("Couldn’t load message"),
                message: nil,
                retryTitle: workspaceLocalized("Try again"),
                retry: { lifecycle.retry(for: row.id) }
            )
        }
    }
}

private func workspaceMailSubject(_ subject: String?) -> String {
    guard let subject, !subject.isEmpty else { return workspaceLocalized("No subject") }
    return subject
}

/// Форма отправки и исходящие одного выбранного ящика.
private struct WorkspaceMailWorkspace: View {
    let source: WorkspaceMailComposeSource
    @Environment(\.dismiss) private var dismiss
    @State private var senders: [WorkspaceMailSender] = []
    @State private var mailbox = ""
    @State private var page: WorkspaceOutgoingPage?
    @State private var error = false
    @State private var unsupportedCopy = false
    @State private var pendingSend = false
    @State private var paging = false
    @State private var route: WorkspaceComposeRoute?
    @State private var request = UUID()
    @State private var drafts: WorkspaceDraftPage?

    var body: some View {
        NavigationStack {
            List {
                Picker("Sender", selection: $mailbox) {
                    ForEach(senders) { sender in Text(sender.address).tag(sender.id) }
                }
                if let drafts {
                    Section("Drafts") {
                        ForEach(drafts.rows) { draft in
                            Button(workspaceMailSubject(draft.form.subject)) {
                                let selected = mailbox
                                let operation = request
                                Task {
                                    do {
                                        let pending = try await source.pending(selected, draft.id)
                                        guard mailbox == selected, request == operation else { return }
                                        if pending { pendingSend = true }
                                        else { route = WorkspaceComposeRoute(mailbox: selected, form: draft.form, draft: draft) }
                                    } catch {
                                        if mailbox == selected, request == operation { self.error = true }
                                    }
                                }
                            }
                        }
                        if let next = drafts.next {
                            Button("Load more mail") {
                                loadMore {
                                    let more = try await next()
                                    return { self.drafts = WorkspaceDraftPage(rows: drafts.rows + more.rows, next: more.next) }
                                }
                            }
                            .disabled(paging)
                        }
                    }
                }
                if let page {
                    Section("Outbox") {
                        ForEach(page.rows) { row in
                            VStack(alignment: .leading) {
                                Text(verbatim: workspaceMailSubject(row.subject))
                                Text(verbatim: row.recipients.joined(separator: ", ")).font(.caption)
                                if row.failed { Text("Delivery failed") } else { Text("Queued") }
                                if row.failed {
                                    Button("Copy to draft") {
                                        let selected = mailbox
                                        let operation = request
                                        Task {
                                            do {
                                                let copy = try await source.copy(selected, row.id)
                                                guard mailbox == selected, request == operation else { return }
                                                route = WorkspaceComposeRoute(mailbox: selected, form: copy, draft: nil, copied: true)
                                            } catch {
                                                guard mailbox == selected, request == operation else { return }
                                                if let mailError = error as? MobileMailError, case .Unsupported = mailError {
                                                    unsupportedCopy = true
                                                } else {
                                                    self.error = true
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if let next = page.next {
                            Button("Load more mail") {
                                loadMore {
                                    let more = try await next()
                                    return { self.page = WorkspaceOutgoingPage(rows: page.rows + more.rows, next: more.next) }
                                }
                            }
                            .disabled(paging)
                        }
                    }
                }
                if error { Button("Try again") { Task { await reload() } } }
            }
            .alert("Delivery is unconfirmed. Check Outbox before sending again.", isPresented: $pendingSend) {
                Button("OK", role: .cancel) {}
            }
            .alert("This message can’t be copied as text.", isPresented: $unsupportedCopy) {
                Button("OK", role: .cancel) {}
            } message: {
                Text("The message contains formatting or attachments.")
            }
            .navigationTitle("Outbox")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .primaryAction) {
                    Button("New message") { route = WorkspaceComposeRoute(mailbox: mailbox, form: WorkspaceMailForm(), draft: nil) }
                        .disabled(mailbox.isEmpty)
                }
            }
            .task {
                do {
                    senders = try await source.senders()
                    mailbox = senders.first?.id ?? ""
                } catch { self.error = true }
            }
            .task(id: mailbox) { await reload() }
            .sheet(item: $route, onDismiss: { Task { await reload() } }) { route in
                WorkspaceMailComposer(source: source, senders: senders, mailbox: route.mailbox,
                                      initial: route.form, draft: route.draft, copied: route.copied)
            }
        }
    }

    /// Продолжает текущую страницу и применяет результат только к выбранному ящику.
    private func loadMore(_ action: @escaping @MainActor () async throws -> @MainActor () -> Void) {
        guard !paging else { return }
        let selected = mailbox
        let operation = request
        paging = true
        Task {
            defer { if request == operation { paging = false } }
            do {
                let apply = try await action()
                guard mailbox == selected, request == operation else { return }
                apply()
            } catch {
                if mailbox == selected, request == operation { self.error = true }
            }
        }
    }

    /// Загружает исходящие только выбранного отправителя.
    private func reload() async {
        guard !mailbox.isEmpty else { return }
        let selected = mailbox
        let operation = UUID()
        request = operation
        paging = false
        page = nil
        drafts = nil
        error = false
        do {
            let result = try await source.outgoing(selected)
            guard mailbox == selected, request == operation, !Task.isCancelled else { return }
            page = result
            let saved = try await source.drafts(selected)
            guard mailbox == selected, request == operation, !Task.isCancelled else { return }
            drafts = saved
        } catch {
            if mailbox == selected, request == operation, !Task.isCancelled { self.error = true }
        }
    }
}

/// Содержит выбранный ящик и исходный черновик одной формы.
private struct WorkspaceComposeRoute: Identifiable {
    let id = UUID()
    let mailbox: String
    let form: WorkspaceMailForm
    let draft: WorkspaceSavedDraft?
    var copied = false
}

/// Редактирует текстовое письмо и сохраняет UUID до подтверждения отправки.
private struct WorkspaceMailComposer: View {
    let source: WorkspaceMailComposeSource
    let senders: [WorkspaceMailSender]
    @Environment(\.dismiss) private var dismiss
    @State private var mailbox: String
    @State private var to: String
    @State private var cc: String
    @State private var bcc: String
    @State private var subject: String
    @State private var bodyText: String
    @State private var draftID = UUID().uuidString
    @State private var saved: WorkspaceMailForm?
    @State private var busy = false
    @State private var copied: Bool
    @State private var uncertain = false
    @State private var error = false

    init(source: WorkspaceMailComposeSource, senders: [WorkspaceMailSender], mailbox: String, initial: WorkspaceMailForm, draft: WorkspaceSavedDraft?, copied: Bool) {
        self.source = source
        self.senders = senders
        _copied = State(initialValue: copied)
        if let draft {
            _draftID = State(initialValue: draft.id)
            _saved = State(initialValue: draft.form)
        }
        _mailbox = State(initialValue: mailbox)
        _to = State(initialValue: initial.to.joined(separator: ", "))
        _cc = State(initialValue: initial.cc.joined(separator: ", "))
        _bcc = State(initialValue: initial.bcc.joined(separator: ", "))
        _subject = State(initialValue: initial.subject)
        _bodyText = State(initialValue: initial.body)
    }

    var body: some View {
        NavigationStack {
            Form {
                Picker("Sender", selection: $mailbox) {
                    ForEach(senders) { sender in Text(sender.address).tag(sender.id) }
                }
                .disabled(saved != nil || busy)
                TextField("To", text: $to)
                    .textInputAutocapitalization(.never)
                    .keyboardType(.emailAddress)
                TextField("Subject", text: $subject)
                TextField("Cc", text: $cc)
                    .textInputAutocapitalization(.never)
                TextField("Bcc", text: $bcc)
                    .textInputAutocapitalization(.never)
                TextEditor(text: $bodyText).frame(minHeight: 160)
                if copied {
                    Text("The original message may have been delivered. Check before sending a copy.")
                        .foregroundStyle(.secondary)
                }
                if error {
                    if uncertain {
                        Text("Delivery is unconfirmed. Check Outbox before sending again.")
                    } else {
                        Text("Couldn’t save or send mail.")
                    }
                }
                Button("Save draft") { Task { await save(close: true) } }
                    .disabled(busy || uncertain)
            }
            .navigationTitle("New message")
            .navigationBarTitleDisplayMode(.inline)
            .interactiveDismissDisabled(busy)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() }.disabled(busy) }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Send") { Task { await send() } }
                        .disabled(busy || uncertain || mailbox.isEmpty || addresses(to).isEmpty)
                }
            }
        }
    }

    /// Разбирает адреса, разделённые запятыми.
    private func addresses(_ value: String) -> [String] {
        value.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
    }

    private var form: WorkspaceMailForm {
        var result = WorkspaceMailForm()
        result.to = addresses(to)
        result.cc = addresses(cc)
        result.bcc = addresses(bcc)
        result.subject = subject
        result.body = bodyText
        return result
    }

    /// Сохраняет форму с прежним UUID и сверяет предыдущую редакцию.
    private func save(close: Bool) async {
        guard !busy else { return }
        busy = true
        error = false
        defer { busy = false }
        do {
            let current = form
            try await source.save(mailbox, draftID, current, saved)
            saved = current
            if close { dismiss() }
        } catch {
            self.error = true
        }
    }

    /// Отправляет только подтверждённую редакцию сохранённого черновика.
    private func send() async {
        guard !busy else { return }
        await save(close: false)
        guard saved == form, !error else { return }
        busy = true
        defer { busy = false }
        do {
            try await source.send(mailbox, draftID, form)
            dismiss()
        } catch {
            self.error = true
            if let mailError = error as? MobileMailError, case .Uncertain = mailError { uncertain = true }
        }
    }
}

/// Показывает подготовленный Core документ без сетевых ресурсов и скриптов.
struct WorkspaceMailHTMLView: View {
    let document: String
    @State private var height: CGFloat = 80

    var body: some View {
        WorkspaceMailWebView(document: document, height: $height)
            .frame(height: height)
    }
}

/// Изолирует WebKit и передаёт наружу только явные переходы по ссылкам.
private struct WorkspaceMailWebView: UIViewRepresentable {
    let document: String
    @Binding var height: CGFloat
    @Environment(\.openURL) private var openURL

    /// Добавляет доверенные настройки цвета для светлой и тёмной темы.
    private static func readableDocument(_ document: String) -> String {
        document.replacingOccurrences(
            of: "</head>",
            with: "<meta name=\"color-scheme\" content=\"light dark\"><style>body{color:CanvasText}</style></head>"
        )
    }

    func makeCoordinator() -> Coordinator {
        Coordinator(height: $height, openURL: openURL)
    }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.defaultWebpagePreferences.allowsContentJavaScript = false
        configuration.websiteDataStore = .nonPersistent()
        let view = WKWebView(frame: .zero, configuration: configuration)
        view.navigationDelegate = context.coordinator
        view.scrollView.isScrollEnabled = false
        view.isOpaque = false
        view.backgroundColor = .clear
        context.coordinator.observe(view)
        view.loadHTMLString(Self.readableDocument(document), baseURL: nil)
        context.coordinator.document = document
        return view
    }

    func updateUIView(_ view: WKWebView, context: Context) {
        guard context.coordinator.document != document else { return }
        context.coordinator.document = document
        view.loadHTMLString(Self.readableDocument(document), baseURL: nil)
    }

    static func dismantleUIView(_ view: WKWebView, coordinator: Coordinator) {
        coordinator.observation = nil
        view.navigationDelegate = nil
        view.stopLoading()
    }

    /// Следит за высотой документа и передаёт безопасные ссылки системе.
    final class Coordinator: NSObject, WKNavigationDelegate {
        var document: String?
        var observation: NSKeyValueObservation?
        let height: Binding<CGFloat>
        let openURL: OpenURLAction

        init(height: Binding<CGFloat>, openURL: OpenURLAction) {
            self.height = height
            self.openURL = openURL
        }

        /// Обновляет высоту после изменения размера содержимого WebKit.
        func observe(_ view: WKWebView) {
            observation = view.scrollView.observe(\.contentSize, options: [.new]) { [weak self] _, change in
                guard let size = change.newValue, size.height.isFinite, size.height > 0 else { return }
                DispatchQueue.main.async {
                    self?.height.wrappedValue = min(max(size.height, 40), 100_000)
                }
            }
        }

        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                     decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
            if action.navigationType == .linkActivated,
               let url = action.request.url,
               ["http", "https"].contains(url.scheme?.lowercased() ?? ""),
               url.user == nil, url.password == nil {
                openURL(url)
                decisionHandler(.cancel)
                return
            }
            let initial = action.navigationType == .other && action.request.url?.absoluteString == "about:blank"
            decisionHandler(initial ? .allow : .cancel)
        }
    }
}
