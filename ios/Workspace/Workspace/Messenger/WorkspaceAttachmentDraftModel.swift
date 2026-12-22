import AVFoundation
import Darwin
import Foundation
import ImageIO
import Observation
import os
import UniformTypeIdentifiers

/// Предел от Core. Swift использует его для ограничения локальной копии.
struct WorkspaceAttachmentPolicy: Sendable {
    let maxBytes: UInt64
}

enum WorkspaceAttachmentDraftFailure: Error, Equatable, Sendable {
    case unsupported
    case empty
    case tooLarge
    case unreadable
    case uploadFailed
}

/// Переносит прогресс и квитанцию из одной операции загрузки.
enum WorkspaceAttachmentUploadUpdate: Sendable {
    case uploading(loadedBytes: UInt64, totalBytes: UInt64)
    case ready
    case failed(WorkspaceAttachmentDraftFailure)
    case canceled
}

/// Команды загрузки отдельного файла в текущий разговор. Квитанцией владеет Core.
struct WorkspaceAttachmentUpload: Sendable {
    let next: @Sendable () async -> WorkspaceAttachmentUploadUpdate?
    let cancel: @Sendable () -> Void
    let send: @Sendable (String) async throws -> String
    var sendDraft: (@Sendable (String, MobileTextDraftVersion?, String?) async throws -> String)? = nil
    var mobile: MobileAttachmentUpload? = nil
    var sendGroup: (@Sendable ([MobileAttachmentUpload], String, MobileTextDraftVersion?, String?) async throws -> String)? = nil
    #if DEBUG
    var sendFixtureGroup: (@Sendable ([WorkspaceStagedAttachment], String) async throws -> String)? = nil
    #endif
}

/// Временная копия одного вложения. Путь действует, пока черновик удерживает копию.
final class WorkspaceStagedAttachment: Identifiable, Sendable {
    let id = UUID()
    let filename: String
    let contentType: String
    let byteCount: UInt64
    let dimensions: MobileAttachmentDimensions?
    let fileURL: URL
    private let directory: URL
    private let removed = OSAllocatedUnfairLock(initialState: false)

    fileprivate init(
        filename: String, contentType: String, byteCount: UInt64,
        dimensions: MobileAttachmentDimensions?, fileURL: URL, directory: URL
    ) {
        self.filename = filename
        self.contentType = contentType
        self.byteCount = byteCount
        self.dimensions = dimensions
        self.fileURL = fileURL
        self.directory = directory
    }

    /// Снимает локальную копию при удалении карточки, даже если её метаданные ещё у читателя.
    fileprivate func removeCopy() {
        removed.withLock { removed in
            guard !removed else { return }
            try? FileManager.default.removeItem(at: directory)
            removed = true
        }
    }

    deinit {
        removeCopy()
    }
}

/// Координирует чтение с провайдером Files и копирует обычные файлы ограниченными блоками.
struct WorkspaceAttachmentStager: Sendable {
    private struct Copy {
        let fileURL: URL
        let directory: URL
        let byteCount: UInt64
    }

    let directory: URL

    init(directory: URL = FileManager.default.temporaryDirectory) {
        self.directory = directory
    }

    /// Готовит приватную копию и читает размеры именно тех байтов, которые будут отправлены.
    func stage(_ source: URL, policy: WorkspaceAttachmentPolicy) async throws -> WorkspaceStagedAttachment {
        let copy = try copySelected(source, policy: policy)
        do {
            let filename = source.lastPathComponent
            let fileExtension = source.pathExtension
            let mime = UTType(filenameExtension: fileExtension)?.preferredMIMEType ?? "application/octet-stream"
            let dimensions = await Self.mediaDimensions(at: copy.fileURL, mime: mime)
            try Task.checkCancellation()
            return WorkspaceStagedAttachment(
                filename: filename, contentType: mime, byteCount: copy.byteCount,
                dimensions: dimensions, fileURL: copy.fileURL, directory: copy.directory
            )
        } catch {
            try? FileManager.default.removeItem(at: copy.directory)
            throw error
        }
    }

    /// Копирует содержимое, пока у приложения открыт доступ через провайдера Files.
    private func copySelected(_ source: URL, policy: WorkspaceAttachmentPolicy) throws -> Copy {
        guard source.isFileURL, !source.lastPathComponent.isEmpty else {
            throw WorkspaceAttachmentDraftFailure.unsupported
        }
        try Task.checkCancellation()

        let scoped = source.startAccessingSecurityScopedResource()
        defer {
            if scoped { source.stopAccessingSecurityScopedResource() }
        }

        // Координатор может заменить URL провайдера. Проверяем исходный URL до его вызова.
        if (try? source.resourceValues(forKeys: [.isSymbolicLinkKey]).isSymbolicLink) == true {
            throw WorkspaceAttachmentDraftFailure.unsupported
        }
        // Для локального файла URL может быть доступен и без отдельного разрешения.
        var result: Result<Copy, Error>?
        var coordinatorError: NSError?
        let coordinator = NSFileCoordinator()
        coordinator.coordinate(readingItemAt: source, options: [], error: &coordinatorError) { coordinatedURL in
            result = Result {
                try copy(coordinatedURL, policy: policy)
            }
        }
        guard coordinatorError == nil, let result else {
            if case let .success(copy)? = result {
                try? FileManager.default.removeItem(at: copy.directory)
            }
            throw WorkspaceAttachmentDraftFailure.unreadable
        }
        return try result.get()
    }

    private func copy(_ source: URL, policy: WorkspaceAttachmentPolicy) throws -> Copy {
        try Task.checkCancellation()
        // Не читать символьные ссылки и не блокироваться на специальных файлах.
        let inputDescriptor = source.withUnsafeFileSystemRepresentation { path in
            path.map { open($0, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC) } ?? -1
        }
        guard inputDescriptor >= 0 else {
            throw errno == ELOOP ? WorkspaceAttachmentDraftFailure.unsupported : .unreadable
        }
        let input = FileHandle(fileDescriptor: inputDescriptor, closeOnDealloc: true)
        var info = stat()
        guard fstat(input.fileDescriptor, &info) == 0 else {
            throw WorkspaceAttachmentDraftFailure.unreadable
        }
        guard info.st_mode & S_IFMT == S_IFREG else {
            throw WorkspaceAttachmentDraftFailure.unsupported
        }

        let stagingDirectory = try makeStagingDirectory()
        var complete = false
        defer {
            if !complete { try? FileManager.default.removeItem(at: stagingDirectory) }
        }
        let destination = stagingDirectory.appendingPathComponent("payload", isDirectory: false)
        let outputDescriptor = destination.withUnsafeFileSystemRepresentation { path in
            path.map { open($0, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600) } ?? -1
        }
        guard outputDescriptor >= 0 else { throw WorkspaceAttachmentDraftFailure.unreadable }
        let output = FileHandle(fileDescriptor: outputDescriptor, closeOnDealloc: true)
        var byteCount: UInt64 = 0

        do {
            while true {
                try Task.checkCancellation()
                let remaining = policy.maxBytes - byteCount
                // Читаем один лишний байт у границы, чтобы отличить конец файла от превышения.
                let chunkSize = remaining >= 64 * 1024 ? 64 * 1024 : Int(remaining) + 1
                guard let chunk = try input.read(upToCount: chunkSize), !chunk.isEmpty else { break }
                guard UInt64(chunk.count) <= remaining else { throw WorkspaceAttachmentDraftFailure.tooLarge }
                try output.write(contentsOf: chunk)
                byteCount += UInt64(chunk.count)
            }
            try output.close()
        } catch is CancellationError {
            throw CancellationError()
        } catch let failure as WorkspaceAttachmentDraftFailure {
            throw failure
        } catch {
            throw WorkspaceAttachmentDraftFailure.unreadable
        }
        try Task.checkCancellation()

        complete = true
        return Copy(fileURL: destination, directory: stagingDirectory, byteCount: byteCount)
    }

    /// Читает заголовок фото или свойства видеодорожки с учётом ориентации.
    private static func mediaDimensions(at url: URL, mime: String) async -> MobileAttachmentDimensions? {
        if mime.hasPrefix("image/") {
            guard let image = CGImageSourceCreateWithURL(url as CFURL, nil),
                  let properties = CGImageSourceCopyPropertiesAtIndex(image, 0, nil) as? [String: Any],
                  let width = properties[kCGImagePropertyPixelWidth as String] as? UInt32,
                  let height = properties[kCGImagePropertyPixelHeight as String] as? UInt32,
                  width > 0, height > 0 else { return nil }
            let orientation = properties[kCGImagePropertyOrientation as String] as? UInt32 ?? 1
            // При повороте на 90° или 270° стороны отображаемого фото меняются местами.
            if (5...8).contains(orientation) {
                return .init(width: height, height: width)
            }
            return .init(width: width, height: height)
        }
        guard mime.hasPrefix("video/") else { return nil }
        let asset = AVURLAsset(url: url, options: [
            AVURLAssetOverrideMIMETypeKey: mime,
            AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue,
        ])
        guard let track = try? await asset.loadTracks(withMediaType: .video).first,
              let (size, transform) = try? await track.load(.naturalSize, .preferredTransform) else { return nil }
        let displayed = CGRect(origin: .zero, size: size).applying(transform).size
        guard let width = UInt32(exactly: displayed.width.rounded()),
              let height = UInt32(exactly: displayed.height.rounded()),
              width > 0, height > 0 else { return nil }
        return .init(width: width, height: height)
    }

    private func makeStagingDirectory() throws -> URL {
        let template = directory.appendingPathComponent("workspace-attachment.XXXXXXXX").path
        var buffer = template.utf8CString
        return try buffer.withUnsafeMutableBufferPointer { path in
            guard let base = path.baseAddress, mkdtemp(base) != nil else {
                throw WorkspaceAttachmentDraftFailure.unreadable
            }
            return URL(fileURLWithFileSystemRepresentation: base, isDirectory: true, relativeTo: nil)
        }
    }
}

/// Принимает результат выбора только для активной операции экрана с тем же маршрутом.
@MainActor
@Observable
final class WorkspaceAttachmentDraftModel {
    struct Selection: Equatable {
        fileprivate let route: WorkspaceHistoryRoute
        fileprivate let id = UUID()
    }

    typealias Stage = @Sendable (URL, WorkspaceAttachmentPolicy) async throws -> WorkspaceStagedAttachment

    var identity: ObjectIdentifier { ObjectIdentifier(self) }
    let route: WorkspaceHistoryRoute
    private(set) var draft: WorkspaceStagedAttachment?
    private(set) var failure: WorkspaceAttachmentDraftFailure?
    private(set) var isStaging = false
    private(set) var progress: Double?
    private var ownReady = false
    private(set) var additional: [WorkspaceAttachmentDraftModel] = []
    var isReady: Bool { (ownReady || (!hasOwnAttachment && !additional.isEmpty)) && additional.allSatisfy(\.isReady) }
    private(set) var isQueueing = false
    @ObservationIgnored private var startUpload: StartUpload?
    @ObservationIgnored private var upload: WorkspaceAttachmentUpload?

    typealias StartUpload = @Sendable (WorkspaceStagedAttachment) throws -> WorkspaceAttachmentUpload

    /// Во время выбора, загрузки и после ошибки отправка ждёт готового файла или снятия карточки.
    private var hasOwnAttachment: Bool { selection != nil || draft != nil || failedSource != nil }
    var hasPendingAttachment: Bool { hasOwnAttachment || !additional.isEmpty }
    private(set) var isAvailable = false
    private var isInvalidated = false
    private var selection: Selection?
    private var pickedMedia: WorkspacePickedMedia?
    private var failedSource: URL?
    var canRetryPreparation: Bool { failedSource != nil }
    @ObservationIgnored private var worker: Task<WorkspaceStagedAttachment, Error>?
    let policy: WorkspaceAttachmentPolicy
    private let stage: Stage

    init(
        route: WorkspaceHistoryRoute,
        policy: WorkspaceAttachmentPolicy,
        stage: @escaping Stage = { try await WorkspaceAttachmentStager().stage($0, policy: $1) }
    ) {
        self.route = route
        self.policy = policy
        self.stage = stage
    }

    var canPick: Bool {
        isAvailable && !hasPendingAttachment && failure == nil
    }

    /// Меняет источник вместе с подпиской истории, которая проверила маршрут.
    func bindUpload(_ startUpload: StartUpload?) {
        self.startUpload = startUpload
    }

    /// Временно блокирует выбор и отправку, сохраняя загрузку и её квитанцию.
    func updateAvailability(_ available: Bool) {
        guard !isInvalidated else { return }
        isAvailable = available
        additional.forEach { $0.updateAvailability(available) }
    }

    func beginSelection() -> Selection? {
        guard canPick else { return nil }
        let selection = Selection(route: route)
        self.selection = selection
        failure = nil
        return selection
    }

    func isCurrentSelection(_ selection: Selection?) -> Bool {
        selection != nil && self.selection == selection
    }

    func cancelSelection(_ selection: Selection) {
        guard self.selection == selection else { return }
        remove()
    }

    func selectionFailed(_ selection: Selection) {
        guard self.selection == selection else { return }
        remove()
        failure = .unreadable
    }

    /// Сохраняет отдельное состояние каждой выбранной копии и запускает загрузки.
    func stageSelections(_ sources: [URL], selection: Selection, media: [WorkspacePickedMedia] = []) async {
        guard self.selection == selection, let first = sources.first else { return }
        let children = sources.dropFirst().map { _ in
            let child = WorkspaceAttachmentDraftModel(route: route, policy: policy, stage: stage)
            child.bindUpload(startUpload)
            child.updateAvailability(isAvailable)
            return child
        }
        pickedMedia = media.first
        for (child, item) in zip(children, media.dropFirst()) { child.pickedMedia = item }
        additional = children
        for (child, source) in zip(children, sources.dropFirst()) {
            if let childSelection = child.beginSelection() {
                Task { await child.stageSelection(source, selection: childSelection) }
            }
        }
        await stageSelection(first, selection: selection)
    }

    func stageSelection(_ source: URL, selection: Selection) async {
        guard let staged = await makeStagedCopy(source, selection: selection) else { return }
        await uploadStagedCopy(staged)
    }

    /// Копирует файл в фоне и применяет результат только к исходному выбору.
    private func makeStagedCopy(_ source: URL, selection: Selection) async -> WorkspaceStagedAttachment? {
        guard self.selection == selection, !isStaging else { return nil }
        isStaging = true
        let policy = self.policy
        let task = Task.detached(priority: .userInitiated) { [stage] in try await stage(source, policy) }
        worker = task
        let result = await withTaskCancellationHandler {
            await task.result
        } onCancel: {
            task.cancel()
        }

        if Task.isCancelled { cancelSelection(selection) }
        guard self.selection == selection else {
            if case let .success(staged) = result { staged.removeCopy() }
            return nil
        }

        self.selection = nil
        worker = nil
        isStaging = false
        switch result {
        case let .success(staged):
            failedSource = nil
            draft = staged
            return staged
        case .failure(is CancellationError):
            return nil
        case let .failure(error):
            failedSource = source
            failure = (error as? WorkspaceAttachmentDraftFailure) ?? .unreadable
            return nil
        }
    }

    /// Загружает принятую копию, пока она остаётся текущей и загрузка ещё не началась.
    private func uploadStagedCopy(_ staged: WorkspaceStagedAttachment) async {
        guard draft?.id == staged.id, upload == nil, let startUpload else { return }
        do {
            let upload = try startUpload(staged)
            self.upload = upload
            progress = 0
            await observeUpload(upload, staged: staged)
        } catch {
            failure = (error as? WorkspaceAttachmentDraftFailure) ?? .uploadFailed
        }
    }

    /// Читает прогресс до первого конечного события и отбрасывает ответы снятой карточки.
    private func observeUpload(_ upload: WorkspaceAttachmentUpload, staged: WorkspaceStagedAttachment) async {
        while let update = await upload.next() {
            guard draft?.id == staged.id else { return }
            switch update {
            case let .uploading(loadedBytes, totalBytes):
                progress = totalBytes == 0 ? 0 : min(1, Double(loadedBytes) / Double(totalBytes))
            case .ready:
                progress = nil
                ownReady = true
                return
            case let .failed(failure):
                progress = nil
                self.failure = failure
                return
            case .canceled:
                removeOwn()
                return
            }
        }
        guard draft?.id == staged.id else { return }
        progress = nil
        failure = .uploadFailed
    }

    /// Повторяет чтение исходного файла, сохраняя остальные выбранные копии.
    func retryPreparation() {
        guard isAvailable, let source = failedSource, selection == nil, draft == nil else { return }
        let selection = Selection(route: route)
        self.selection = selection
        failure = nil
        Task { await stageSelection(source, selection: selection) }
    }

    /// Повторяет неуспешную загрузку сохранённой копии в прежний разговор.
    func retryUpload() {
        guard isAvailable, !isQueueing, let draft, failure == .uploadFailed else { return }
        upload?.cancel()
        upload = nil
        failure = nil
        Task { await uploadStagedCopy(draft) }
    }

    /// Повтор очереди использует прежнюю квитанцию. Успешная запись передаёт её очереди.
    func send(_ markdown: String) async throws -> String {
        try await sendDraft(markdown, nil, nil)
    }

    /// Передаёт очереди версию подписи вместе с файлом.
    func sendDraft(_ markdown: String, _ version: MobileTextDraftVersion?, _ replySource: String?) async throws -> String {
        let primary = hasOwnAttachment ? self : additional.first
        guard isAvailable, isReady, !isQueueing, let primary, let draft = primary.draft, let upload = primary.upload else {
            throw WorkspaceTextComposerFailure.unavailable
        }
        isQueueing = true
        defer {
            isQueueing = false
        }
        let id: String
        do {
            let others = primary === self ? additional : Array(additional.dropFirst())
            #if DEBUG
            if !others.isEmpty, let sendFixtureGroup = upload.sendFixtureGroup {
                let drafts = [draft] + others.compactMap(\.draft)
                guard drafts.count == others.count + 1 else { throw WorkspaceTextComposerFailure.unavailable }
                id = try await sendFixtureGroup(drafts, markdown)
            } else {
                id = try await sendProductionOrSingle(upload, others: others, markdown: markdown, version: version, replySource: replySource)
            }
            #else
            id = try await sendProductionOrSingle(upload, others: others, markdown: markdown, version: version, replySource: replySource)
            #endif

        } catch WorkspaceTextComposerFailure.draftDestinationChanged {
            // Квитанция прежней темы больше не подходит. Повторно используем локальную копию.
            if primary.draft?.id == draft.id {
                if primary === self { reuploadAfterDestinationChange() }
                additional.forEach { $0.reuploadAfterDestinationChange() }
            }
            throw WorkspaceTextComposerFailure.draftDestinationChanged
        }
        if primary.draft?.id == draft.id {
            primary.upload = nil
            remove()
        }
        return id
    }

    /// Отправляет обычную группу или один файл через квитанцию Core.
    private func sendProductionOrSingle(_ upload: WorkspaceAttachmentUpload, others: [WorkspaceAttachmentDraftModel],
                                        markdown: String, version: MobileTextDraftVersion?, replySource: String?) async throws -> String {
        if !others.isEmpty {
            guard let sendGroup = upload.sendGroup, let first = upload.mobile else { throw WorkspaceTextComposerFailure.unavailable }
            let uploads = others.compactMap { $0.upload?.mobile }
            guard uploads.count == others.count else { throw WorkspaceTextComposerFailure.unavailable }
            return try await sendGroup([first] + uploads, markdown, version, replySource)
        } else if let sendDraft = upload.sendDraft {
            return try await sendDraft(markdown, version, replySource)
        } else {
            guard replySource == nil else { throw WorkspaceTextComposerFailure.unavailable }
            return try await upload.send(markdown)
        }
    }

    private func reuploadAfterDestinationChange() {
        guard let draft else { return }
        upload?.cancel()
        upload = nil
        ownReady = false
        failure = nil
        Task { await uploadStagedCopy(draft) }
    }

    func removeAdditional(_ child: WorkspaceAttachmentDraftModel) {
        guard !isQueueing, let index = additional.firstIndex(where: { $0 === child }) else { return }
        additional.remove(at: index).remove()
    }

    /// Снимает первую карточку, сохраняя состояние остальных операций.
    func removeFirst() {
        guard !isQueueing else { return }
        removeOwn()
    }

    func remove() {
        additional.forEach { $0.remove() }
        additional = []
        removeOwn()
    }

    private func removeOwn() {
        upload?.cancel()
        upload = nil
        progress = nil
        ownReady = false
        isQueueing = false
        selection = nil
        worker?.cancel()
        worker = nil
        isStaging = false
        // После отмены Core не примет эту квитанцию. Открытый дескриптор остаётся у Core.
        draft?.removeCopy()
        draft = nil
        failure = nil
        failedSource = nil
        pickedMedia = nil
    }

    func invalidate() {
        isInvalidated = true
        isAvailable = false
        startUpload = nil
        remove()
    }
}
