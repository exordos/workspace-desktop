import QuickLook
import SwiftUI

/// Кнопка файла в пузыре сообщения.
struct WorkspaceReceivedAttachmentRow: View {
    let attachment: WorkspaceReceivedAttachment
    let enabled: Bool
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            Label {
                Text(attachment.displayName)
                    .lineLimit(2)
            } icon: {
                Image(systemName: "doc")
                    .accessibilityHidden(true)
            }
            .font(.subheadline)
            .frame(minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .accessibilityHint(Text("Opens file preview"))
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
            .navigationTitle("File preview")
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
