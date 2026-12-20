import PhotosUI
import SwiftUI
import CoreTransferable
import os
import AVFoundation
import ImageIO
import UniformTypeIdentifiers

/// Скрепка в поле сообщения открывает системный выбор одного файла.
struct WorkspaceAttachmentPicker: View {
    let model: WorkspaceAttachmentDraftModel

    @State private var selection: WorkspaceAttachmentDraftModel.Selection?
    @State private var isPresented = false
    @State private var showPhotos = false
    @State private var photoRoute: WorkspaceHistoryRoute?
    @State private var photos: [PhotosPickerItem] = []
    @State private var photoTask: Task<Void, Never>?
    @State private var mediaFailure: LocalizedStringKey?

    var body: some View {
        let presentedSelection = selection
        Menu {
            Button("Photo or video", systemImage: "photo.on.rectangle") {
                photoRoute = model.route
                showPhotos = true
            }
            Button("Choose file", systemImage: "doc") {
                guard let selection = model.beginSelection() else { return }
                self.selection = selection
                isPresented = true
            }
        } label: {
            Image(systemName: "paperclip")
                .font(.body)
                .rotationEffect(.degrees(-45))
                .foregroundStyle(WorkspaceColors.secondaryText)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(!model.canPick)
        .accessibilityLabel("Attach file")
        .accessibilityIdentifier("workspace.composer.attach-file")
        .photosPicker(isPresented: $showPhotos, selection: $photos, matching: .any(of: [.images, .videos]))
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            guard photoRoute == model.route else {
                photos = []
                return
            }
            guard let selection = model.beginSelection() else {
                photos = []
                return
            }
            self.selection = selection
            photoTask?.cancel()
            photoTask = Task { @MainActor in
                var copies: [WorkspacePickedMedia] = []
                defer {

                    photos = []
                    photoTask = nil
                    if self.selection == selection { self.selection = nil }
                }
                mediaFailure = nil
                for item in items {
                    guard !Task.isCancelled, model.isCurrentSelection(selection) else { return }
                    do {
                        let copy = try await WorkspacePickedMedia.load(item, limit: model.policy.maxBytes)
                        copies.append(copy)
                    } catch {
                        mediaFailure = "Couldn’t prepare a selected photo or video. Check the file size and try again."
                    }
                }
                guard !Task.isCancelled else { model.cancelSelection(selection); return }
                if copies.isEmpty { model.cancelSelection(selection) }
                else { await model.stageSelections(copies.map(\.url), selection: selection, media: copies) }
            }
        }
        .alert("Media selection", isPresented: Binding(get: { mediaFailure != nil }, set: { if !$0 { mediaFailure = nil } })) {
            Button("OK", role: .cancel) { mediaFailure = nil }
        } message: { if let mediaFailure { Text(mediaFailure) } }
        .onDisappear {
            photoTask?.cancel()
            if let selection { model.cancelSelection(selection) }
        }
        .fileImporter(
            isPresented: Binding(
                get: { isPresented && model.isCurrentSelection(presentedSelection) },
                set: { isPresented = $0 }
            ),
            allowedContentTypes: [.data],
            allowsMultipleSelection: true
        ) { result in
            guard let presentedSelection, presentedSelection == selection else { return }
            selection = nil
            switch result {
            case let .success(urls):
                guard !urls.isEmpty else {
                    model.cancelSelection(presentedSelection)
                    return
                }
                Task { await model.stageSelections(urls, selection: presentedSelection) }
            case .failure:
                model.selectionFailed(presentedSelection)
            }
        } onCancellation: {
            guard let presentedSelection, presentedSelection == selection else { return }
            selection = nil
            model.cancelSelection(presentedSelection)
        }
    }
}

/// Показывает подготовку, имя готового файла или безопасное описание ошибки.
struct WorkspaceAttachmentDraftNotice: View {
    let model: WorkspaceAttachmentDraftModel
    var parentQueueing = false

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            WorkspaceSingleAttachmentNotice(model: model, parentQueueing: parentQueueing, remove: model.removeFirst)
            ForEach(model.additional, id: \.identity) { child in
                WorkspaceSingleAttachmentNotice(model: child, parentQueueing: parentQueueing || model.isQueueing) {
                    model.removeAdditional(child)
                }
            }
        }
    }

}

private struct WorkspaceSingleAttachmentNotice: View {
    let model: WorkspaceAttachmentDraftModel
    let parentQueueing: Bool
    let remove: () -> Void

    @ViewBuilder var body: some View {
        if let draft = model.draft {
            VStack(alignment: .leading, spacing: 2) {
                WorkspaceAttachmentDraftRow(
                    filename: draft.filename,
                    fileURL: draft.fileURL,
                    contentType: draft.contentType,
                    removalDisabled: parentQueueing || model.isQueueing,
                    remove: remove
                )
                if let progress = model.progress {
                    ProgressView(value: progress)
                        .accessibilityLabel("Uploading file")
                } else if let failure = model.failure {
                    failureNotice(failure)
                    if failure == .uploadFailed {
                        Button("Retry upload", action: model.retryUpload)
                            .disabled(!model.isAvailable || parentQueueing)
                            .accessibilityIdentifier("workspace.composer.retry-upload")
                    }
                }
            }
        } else if model.isStaging {
            HStack(spacing: 8) {
                ProgressView()
                Text("Preparing file…").font(.footnote)
                Spacer()
                Button("Cancel", action: remove)
                    .font(.footnote)
                    .frame(minHeight: 44)
            }
        } else if let failure = model.failure {
            HStack {
                failureNotice(failure)
                if model.canRetryPreparation {
                    Button("Try again", action: model.retryPreparation)
                        .disabled(!model.isAvailable || parentQueueing)
                }
                Button("Remove", action: remove).disabled(parentQueueing)
            }
        }
    }

    private func failureNotice(_ failure: WorkspaceAttachmentDraftFailure) -> some View {
        Text(failure.message)
            .font(.footnote)
            .foregroundStyle(WorkspaceColors.error)
    }
}

private struct WorkspaceAttachmentDraftRow: View {
    let filename: String
    var fileURL: URL? = nil
    var contentType: String? = nil
    var removalDisabled = false
    @State private var thumbnail: UIImage?
    let remove: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Group {
                if let thumbnail {
                    Image(uiImage: thumbnail).resizable().scaledToFill()
                } else {
                    Image(systemName: "doc").foregroundStyle(WorkspaceColors.secondaryText)
                }
            }
            .frame(width: 40, height: 40)
            .background(Color(.tertiarySystemFill))
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .accessibilityHidden(true)
            Text(verbatim: filename)
                .font(.footnote)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer()
            Button(action: remove) {
                Image(systemName: "xmark")
                    .font(.footnote)
                    .frame(width: 44, height: 44)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .disabled(removalDisabled)
            .accessibilityLabel("Remove file")
            .accessibilityIdentifier("workspace.composer.remove-file")
        }
        .task(id: fileURL) {
            thumbnail = nil
            guard let fileURL, let contentType, let type = UTType(mimeType: contentType) else { return }
            if type.conforms(to: .movie) {
                let preparation = Task.detached(priority: .utility) {
                    WorkspaceDraftFrameGenerator(url: fileURL, contentType: contentType)
                }
                let generator = await preparation.value
                guard !Task.isCancelled, let generator else { return }
                let frame = Task { try? await generator.image() }
                let image = await withTaskCancellationHandler {
                    await frame.value
                } onCancel: {
                    frame.cancel()
                    generator.cancel()
                }
                if !Task.isCancelled { thumbnail = image.map { UIImage(cgImage: $0) } }
            } else if type.conforms(to: .image) {
                let image = await Task.detached(priority: .utility) { () -> UIImage? in
                    guard let source = CGImageSourceCreateWithURL(fileURL as CFURL, nil),
                          let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                            kCGImageSourceCreateThumbnailFromImageAlways: true,
                            kCGImageSourceCreateThumbnailWithTransform: true,
                            kCGImageSourceThumbnailMaxPixelSize: 160
                          ] as CFDictionary) else { return nil }
                    return UIImage(cgImage: image)
                }.value
                if !Task.isCancelled { thumbnail = image }
            }
        }
    }
}

private extension WorkspaceAttachmentDraftFailure {
    var message: LocalizedStringKey {
        switch self {
        case .unsupported: "Choose a regular file."
        case .empty: "This file is empty."
        case .tooLarge: "This file is too large to attach."
        case .unreadable: "Couldn’t open this file. Try choosing it again."
        case .uploadFailed: "Couldn’t upload the file. Try again."
        }
    }
}

#Preview("Staged attachment") {
    WorkspaceAttachmentDraftRow(filename: "Отчёт за декабрь.pdf", remove: {})
        .padding(.horizontal)
        .background(WorkspaceColors.Chat.rowFill)
        .preferredColorScheme(.dark)
}

/// Photos передаёт временный файл только на время импорта. Копия живёт до передачи в очередь.
final class WorkspacePickedMedia: Transferable, Sendable {
    let url: URL

    private init(url: URL) { self.url = url }

    deinit {
        try? FileManager.default.removeItem(at: url.deletingLastPathComponent())
    }

    private static let limit = OSAllocatedUnfairLock(initialState: UInt64(0))
    @MainActor private static var loading = false

    /// Передаёт предел Core обработчику файла на время одного импорта.
    @MainActor static func load(_ item: PhotosPickerItem, limit maxBytes: UInt64) async throws -> WorkspacePickedMedia {
        while loading {
            try await Task.sleep(for: .milliseconds(50))
        }
        try Task.checkCancellation()
        loading = true
        limit.withLock { $0 = maxBytes }
        defer {
            limit.withLock { $0 = 0 }
            loading = false
        }
        guard let media = try await item.loadTransferable(type: Self.self) else {
            throw WorkspaceAttachmentDraftFailure.unreadable
        }
        return media
    }

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .movie) { received in
            try copy(received.file)
        }
        FileRepresentation(importedContentType: .image) { received in
            try copy(received.file)
        }
    }

    /// Сохраняет файл вне временной области Photos с исходным расширением.
    private static func copy(_ source: URL) throws -> Self {
        let maxBytes = limit.withLock { $0 }
        let size = try source.resourceValues(forKeys: [.fileSizeKey]).fileSize
        guard let size, size > 0 else { throw WorkspaceAttachmentDraftFailure.empty }
        guard UInt64(size) <= maxBytes else { throw WorkspaceAttachmentDraftFailure.tooLarge }
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent(source.lastPathComponent)
        do {
            try FileManager.default.copyItem(at: source, to: url)
            return Self(url: url)
        } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
    }

}

/// Передаёт отмену генератору кадра из обработчика отмены задачи.
private final class WorkspaceDraftFrameGenerator: @unchecked Sendable {
    private let generator: AVAssetImageGenerator
    private let directory: URL

    /// Создаёт отдельную копию с расширением для распознавания видео системой.
    init?(url: URL, contentType: String) {
        guard let ext = UTType(mimeType: contentType)?.preferredFilenameExtension,
              ext.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber) }) else { return nil }
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let preview = directory.appendingPathComponent("preview").appendingPathExtension(ext)
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            try FileManager.default.copyItem(at: url, to: preview)
        } catch {
            try? FileManager.default.removeItem(at: directory)
            return nil
        }
        self.directory = directory
        generator = AVAssetImageGenerator(asset: AVURLAsset(url: preview))
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: 160, height: 160)
    }

    deinit { try? FileManager.default.removeItem(at: directory) }

    /// Получает первый кадр видео.
    func image() async throws -> CGImage {
        try await generator.image(at: .zero).image
    }

    /// Останавливает извлечение при закрытии карточки.
    func cancel() {
        generator.cancelAllCGImageGeneration()
    }
}
