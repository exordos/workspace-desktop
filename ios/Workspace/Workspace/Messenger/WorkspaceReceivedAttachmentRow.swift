import QuickLook
import SwiftUI
import UniformTypeIdentifiers

/// Кнопка файла в пузыре сообщения.
struct WorkspaceReceivedAttachmentRow: View {
    let attachment: WorkspaceReceivedAttachment
    var target: WorkspaceReceivedAttachmentTarget? = nil
    var source: WorkspaceReceivedAttachmentPreviewSource? = nil
    let enabled: Bool
    let thumbnailEnabled: Bool
    var onScreen: Bool = true
    var mediaRatio: CGFloat = 304 / 197
    let open: () -> Void
    @Environment(\.workspaceInlineMediaCache) private var cache
    @State private var thumbnail: WorkspaceReceivedAttachmentThumbnailModel?

    init(attachment: WorkspaceReceivedAttachment, target: WorkspaceReceivedAttachmentTarget? = nil,
         source: WorkspaceReceivedAttachmentPreviewSource? = nil, enabled: Bool, thumbnailEnabled: Bool = true, mediaRatio: CGFloat = 304 / 197, onScreen: Bool = true, open: @escaping () -> Void) {
        self.attachment = attachment
        self.target = target
        self.source = source
        self.enabled = enabled
        self.thumbnailEnabled = thumbnailEnabled
        self.mediaRatio = mediaRatio
        self.onScreen = onScreen
        self.open = open
    }

    @State private var retry = 0

    private struct LoadIdentity: Hashable {
        let target: WorkspaceReceivedAttachmentTarget?
        let enabled: Bool
        let hasSource: Bool
        let video: Bool
        let onScreen: Bool
        let image: Bool
        let retry: Int
    }

    private var key: WorkspaceInlineMediaKey? {
        guard enabled, thumbnailEnabled, let target else { return nil }
        return .init(target: target, video: attachment.kind == .video)
    }

    private var displayedThumbnail: WorkspaceReceivedAttachmentThumbnailModel? {
        // Чтение состояния строки обновляет её после создания записи в кэше.
        _ = thumbnail
        guard let key else { return nil }
        return cache?.peek(key)
    }

    private var isMedia: Bool { attachment.kind == .image || attachment.kind == .video }

    var body: some View {
        Group {
            if isMedia {
                inlineMedia
            } else {
                fileCard
            }
        }
        .task(id: LoadIdentity(target: target, enabled: enabled, hasSource: source != nil,
                               video: attachment.kind == .video, onScreen: onScreen, image: isMedia && thumbnailEnabled, retry: retry)) {
            if enabled, thumbnailEnabled, isMedia, let target, let source, let cache {
                thumbnail = cache.model(.init(target: target, video: attachment.kind == .video), source: source)
            } else {
                thumbnail = nil
            }
        }
        .onDisappear { thumbnail = nil }
    }

    /// Показывает фото или видео в пузыре с ограниченной шириной.
    private var inlineMedia: some View {
        VStack(alignment: .leading, spacing: 4) {
            Button(action: open) {
                Color(.tertiarySystemFill)
                    .aspectRatio(mediaRatio, contentMode: .fit)
                    .overlay {
                        if let image = displayedThumbnail?.image {
                            GeometryReader { geometry in
                                Image(uiImage: image)
                                    .resizable()
                                    .scaledToFill()
                                    .frame(width: geometry.size.width, height: geometry.size.height)
                                    .clipped()
                            }
                        } else {
                            Image(systemName: icon)
                                .font(.title2)
                                .foregroundStyle(WorkspaceColors.secondaryText)
                        }
                    }
                    .overlay {
                        if attachment.kind == .video {
                            Image(systemName: "play.circle.fill")
                                .font(.system(size: 36))
                                .foregroundStyle(.white)
                                .shadow(radius: 3)
                        }
                    }
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .contentShape(RoundedRectangle(cornerRadius: 8))
            }
            .buttonStyle(.plain)
            .disabled(!enabled)
            .accessibilityLabel(attachment.displayName)
            .accessibilityHint(Text("Opens file preview"))
            .overlay(alignment: .bottomTrailing) {
                if displayedThumbnail?.unavailable == true, enabled, thumbnailEnabled, let target {
                    Button {
                        cache?.removeForRetry(.init(target: target, video: attachment.kind == .video))
                        retry += 1
                    } label: {
                        Image(systemName: "arrow.clockwise").padding(8)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text("Try again"))
                }
            }

        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// Оставляет документы и аудио в списке файлов.
    private var fileCard: some View {
        Button(action: open) {
            HStack(spacing: 12) {
                Image(systemName: icon)
                    .foregroundStyle(WorkspaceColors.secondaryText)
                    .frame(width: 40, height: 40)
                    .background(Color(.tertiarySystemFill))
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(attachment.displayName).lineLimit(2)
                    Text(metadataLabel).foregroundStyle(WorkspaceColors.secondaryText)
                }
                .font(.subheadline)
            }
            .frame(minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .accessibilityHint(Text("Opens file preview"))
    }

    private var metadataLabel: String {
        guard let size = attachment.declaredSizeBytes, size > 0 else { return typeLabel }
        let formatted = ByteCountFormatter.string(fromByteCount: Int64(clamping: size), countStyle: .file)
        return "\(typeLabel) · \(formatted)"
    }

    private var typeLabel: String {
        let ext = (attachment.displayName as NSString).pathExtension
        if !ext.isEmpty { return ext.uppercased() }
        if let mime = attachment.contentType, let ext = UTType(mimeType: mime)?.preferredFilenameExtension {
            return ext.uppercased()
        }
        switch attachment.kind {
        case .image: return "Image"
        case .video: return "Video"
        case .audio: return "Audio"
        case .file: return "File"
        }
    }

    private var icon: String {
        switch attachment.kind {
        case .image: return "photo"
        case .video: return "film"
        case .audio: return "waveform"
        case .file: return "doc"
        }
    }
}

/// Одно системное окно на экран истории. Смена данных не заменяет открытое окно.
struct WorkspaceReceivedAttachmentPreviewPresentation: ViewModifier {
    let model: WorkspaceReceivedAttachmentPreviewModel?

    func body(content: Content) -> some View {
        let id = model?.presentation?.id
        content
            .sheet(item: Binding(
                get: { model?.presentation.map { Selection(id: $0.id) } },
                set: { if $0 == nil, let id { model?.close(id) } }
            )) { selection in
                if let model {
                    WorkspaceReceivedAttachmentPreviewSheet(model: model, id: selection.id)
                }
            }
            .onDisappear { model?.close() }
    }

    private struct Selection: Identifiable {
        let id: UUID
    }
}

private struct WorkspaceReceivedAttachmentPreviewSheet: View {
    @Environment(\.dismiss) private var dismiss
    let model: WorkspaceReceivedAttachmentPreviewModel
    let id: UUID

    var body: some View {
        NavigationStack {
            Group {
                if let presentation = model.presentation, presentation.id == id {
                    switch presentation.phase {
                    case .loading:
                        ProgressView("Opening attachment…")
                    case .ready(let url):
                        if QLPreviewController.canPreview(url as NSURL) {
                            WorkspaceReceivedAttachmentQuickLook(url: url)
                        } else {
                            ContentUnavailableView("Preview unavailable", systemImage: "doc")
                        }
                    case .failed:
                        ContentUnavailableView(
                            "Couldn’t open attachment", systemImage: "exclamationmark.circle"
                        )
                    }
                }
            }
            .workspaceNavigationTitle("File preview")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") {
                        model.close(id)
                        dismiss()
                    }
                }
            }
        }
        .onDisappear { model.close(id) }
    }
}

/// Quick Look получает ровно один локальный элемент и открывает его в режиме просмотра.
private struct WorkspaceReceivedAttachmentQuickLook: UIViewControllerRepresentable {
    let url: URL

    func makeCoordinator() -> Coordinator {
        Coordinator(url: url)
    }

    func makeUIViewController(context: Context) -> QLPreviewController {
        let controller = QLPreviewController()
        controller.dataSource = context.coordinator
        controller.delegate = context.coordinator
        return controller
    }

    func updateUIViewController(_ controller: QLPreviewController, context: Context) {}

    final class Coordinator: NSObject, QLPreviewControllerDataSource, QLPreviewControllerDelegate {
        private let item: NSURL

        init(url: URL) {
            item = url as NSURL
        }

        func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }

        func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> any QLPreviewItem {
            item
        }

        nonisolated func previewController(
            _ controller: QLPreviewController, editingModeFor previewItem: any QLPreviewItem
        ) -> QLPreviewItemEditingMode {
            .disabled
        }

        nonisolated func previewController(
            _ controller: QLPreviewController, shouldOpen url: URL, for item: any QLPreviewItem
        ) -> Bool {
            false
        }
    }
}

#if DEBUG
#Preview("Received attachment") {
    WorkspaceReceivedAttachmentFixture()
        .environment(\.dynamicTypeSize, .accessibility2)
}

/// Изолированный пример для VoiceOver и динамического размера шрифта, с одним тестовым файлом.
private struct WorkspaceReceivedAttachmentFixture: View {
    private static let record = WorkspaceReceivedAttachment(id: "fixture-file", displayName: "Project brief.txt")
    private static let target = WorkspaceReceivedAttachmentTarget(
        route: .init(scopeID: .init(owner: .init(
            accountID: "preview",
            organizationID: "preview",
            server: "https://example.test",
            projectID: "preview",
            userID: "preview"
        ), generation: 1), chatID: .init(rawValue: "preview")),
        messageID: "fixture-message",
        referenceID: record.id
    )

    @State private var model = WorkspaceReceivedAttachmentPreviewModel(
        route: Self.target.route,
        source: .init(acquire: { _ in
            let url = FileManager.default.temporaryDirectory
                .appendingPathComponent(UUID().uuidString)
                .appendingPathExtension("txt")
            try Data("Synthetic attachment preview.".utf8).write(to: url, options: .atomic)
            return .init(fileURL: url, release: { try? FileManager.default.removeItem(at: url) })
        }, waitForRevocation: { _ in
            let events = AsyncStream<Void>.makeStream()
            defer { events.continuation.finish() }
            var iterator = events.stream.makeAsyncIterator()
            _ = await iterator.next()
        })
    )

    var body: some View {
        VStack(alignment: .leading) {
            WorkspaceReceivedAttachmentRow(attachment: Self.record, enabled: model.hasAccess) {
                model.open(Self.target)
            }
            WorkspaceReceivedAttachmentRow(
                attachment: .init(id: "revoked-file", displayName: "A longer project attachment name.txt"),
                enabled: false,
                open: {}
            )
        }
        .padding()
        .modifier(WorkspaceReceivedAttachmentPreviewPresentation(model: model))
        .onAppear {
            model.synchronize(visibleTargets: [Self.target])
            model.setAccess(true)
        }
    }
}
#endif
