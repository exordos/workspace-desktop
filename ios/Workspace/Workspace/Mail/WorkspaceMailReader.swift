import SwiftUI
import QuickLook
import WebKit

/// Загружает выбранное письмо по ссылке из текущего списка.
struct WorkspaceMailReader: View {
    let row: WorkspaceMailRow
    let opened: () -> Void
    let reply: (MobileMailReplyMode) -> Void
    @State private var markedOnOpen = false
    @State private var lifecycle = WorkspaceScreenLifecycle<String, WorkspaceMailDetail>()
    @State private var previewURL: URL?
    @State private var downloadID: String?
    @State private var downloadFailed = false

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
        .onAppear { lifecycle.start(for: row.id) { try await row.loadDetail() } }
        .onChange(of: loaded) {
            if loaded, !markedOnOpen {
                markedOnOpen = true
                opened()
            }
        }
        .onDisappear {
            lifecycle.stop(for: row.id)
            downloadID = nil
        }
        .quickLookPreview($previewURL)
        .onChange(of: previewURL) { old, new in
            if new == nil, let old { try? FileManager.default.removeItem(at: old.deletingLastPathComponent()) }
        }
        .alert("Couldn’t open attachment", isPresented: $downloadFailed) {
            Button("OK", role: .cancel) {}
        }
    }

    private var loaded: Bool {
        if case .ready = lifecycle.phase { return true }
        return false
    }

    private func content(_ detail: WorkspaceMailDetail) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text(verbatim: workspaceMailSubject(detail.subject))
                    .font(.custom("Inter-Medium", size: 16, relativeTo: .callout))
                    .accessibilityAddTraits(.isHeader)
                    .padding(.bottom, 12)
                sender(detail)
                bodyText(detail)
                if !detail.attachments.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(detail.attachments) { item in
                            attachment(item)
                        }
                    }
                }
                if row.message != nil {
                    HStack(spacing: 8) {
                        Spacer()
                        replyButton("Reply", icon: "arrowshape.turn.up.left", mode: .reply)
                        replyButton("Reply all", icon: "arrowshape.turn.up.left.2", mode: .replyAll)
                        replyButton("Forward", icon: "arrowshape.turn.up.right", mode: .forward)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 12)
            .padding(.vertical, 16)
        }
    }

    private func sender(_ detail: WorkspaceMailDetail) -> some View {
        HStack(spacing: 8) {
            WorkspaceMailAvatar(name: detail.from)
            VStack(alignment: .leading, spacing: 4) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(verbatim: detail.from)
                        .font(.custom("Inter-SemiBold", size: 14, relativeTo: .subheadline))
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if let date = detail.date {
                        Text(date, format: .dateTime.day().month().year())
                            .foregroundStyle(WorkspaceColors.secondaryText)
                    }
                }
                Group {
                    if let address = detail.fromAddress, address != detail.from {
                        Text(verbatim: address).lineLimit(1)
                    }
                    if !detail.to.isEmpty {
                        Text("To: \(detail.to.formatted(.list(type: .and).locale(WorkspaceLocalization.shared.locale)))")
                    }
                    if !detail.cc.isEmpty {
                        Text("Cc: \(detail.cc.formatted(.list(type: .and).locale(WorkspaceLocalization.shared.locale)))")
                    }
                }
                .foregroundStyle(WorkspaceColors.secondaryText)
            }
        }
        .font(WorkspaceType.messageBody)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private func bodyText(_ detail: WorkspaceMailDetail) -> some View {
        if let html = detail.safeHTML {
            WorkspaceMailImageHTMLView(
                document: html, references: detail.imageRefs,
                loadRemote: detail.loadRemoteImage ?? { await WorkspaceMailRemoteImages.load($0) }
            )
            .id(row.id)
            .accessibilityIdentifier("workspace.mail.message-html")
        } else if let body = detail.body, !body.isEmpty {
            Text(verbatim: body)
                .font(WorkspaceType.messageBody)
                .textSelection(.enabled)
                .accessibilityIdentifier("workspace.mail.message-body")
        } else {
            Text("No plain text available")
                .font(WorkspaceType.messageBody)
                .foregroundStyle(WorkspaceColors.secondaryText)
        }
    }

    private func attachment(_ item: WorkspaceMailAttachment) -> some View {
        Button { download(item) } label: {
            HStack(spacing: 10) {
                Image(systemName: "paperclip")
                VStack(alignment: .leading, spacing: 4) {
                    if item.available { Text(verbatim: item.name).lineLimit(1) }
                    else { Text("Attachment unavailable") }
                    if item.available, let bytes = item.sizeBytes {
                        Text(Int64(clamping: bytes), format: .byteCount(style: .file)).font(.caption)
                    }
                }
                Spacer()
                if downloadID == item.id { ProgressView() }
                else if item.available { Image(systemName: "arrow.down.circle") }
            }
            .font(WorkspaceType.messageBody)
            .padding(10)
            .frame(minHeight: 44)
            .background(WorkspaceColors.Chat.rowFill, in: RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .disabled(downloadID != nil || !item.available)
    }

    private func replyButton(_ title: LocalizedStringKey, icon: String, mode: MobileMailReplyMode) -> some View {
        Button { reply(mode) } label: {
            Image(systemName: icon)
                .font(.system(size: 20, weight: .light))
                .frame(width: 60, height: 40)
                .background(WorkspaceColors.Chat.rowFill, in: RoundedRectangle(cornerRadius: 8))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(title))
    }

    private func download(_ item: WorkspaceMailAttachment) {
        guard downloadID == nil else { return }
        downloadID = item.id
        Task {
            do {
                let bytes = try await item.download()
                guard downloadID == item.id, !Task.isCancelled else { return }
                previewURL = try Self.previewFile(bytes, name: item.name)
            } catch {
                if downloadID == item.id { downloadFailed = true }
            }
            if downloadID == item.id { downloadID = nil }
        }
    }

    /// Quick Look получает только файл в выделенной временной папке.
    private static func previewFile(_ bytes: Data, name: String) throws -> URL {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        let leaf = (name as NSString).lastPathComponent
        let safeName = leaf.isEmpty || leaf == "." || leaf == ".." ? "Attachment" : leaf
        let url = directory.appendingPathComponent(safeName, isDirectory: false)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        do {
            try bytes.write(to: url, options: [.atomic, .completeFileProtection])
        } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
        return url
    }

    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func failure(_ error: any Error) -> WorkspaceScreenStatus.State {
        switch error as? WorkspaceMailSourceError {
        case .denied, .staleSession, .notFound:
            .empty(title: workspaceLocalized("Message unavailable"), message: nil)
        case .unavailable, .uncertain, nil:
            .error(title: workspaceLocalized("Couldn’t load message"), message: nil,
                   retryTitle: workspaceLocalized("Try again"), retry: { lifecycle.retry(for: row.id) })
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
