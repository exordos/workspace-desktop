import Darwin
import Foundation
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
}

/// Временная копия одного вложения. Путь действует, пока черновик удерживает копию.
final class WorkspaceStagedAttachment: Identifiable, Sendable {
    let id = UUID()
    let filename: String
    let contentType: String
    let byteCount: UInt64
    let fileURL: URL
    private let directory: URL
    private let removed = OSAllocatedUnfairLock(initialState: false)

    fileprivate init(filename: String, contentType: String, byteCount: UInt64, fileURL: URL, directory: URL) {
        self.filename = filename
        self.contentType = contentType
        self.byteCount = byteCount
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
    let directory: URL

    init(directory: URL = FileManager.default.temporaryDirectory) {
        self.directory = directory
    }

    /// Копирует выбранный файл из Files с проверкой размера.
    func stage(_ source: URL, policy: WorkspaceAttachmentPolicy) throws -> WorkspaceStagedAttachment {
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
        var result: Result<WorkspaceStagedAttachment, Error>?
        var coordinatorError: NSError?
        let coordinator = NSFileCoordinator()
        coordinator.coordinate(readingItemAt: source, options: [], error: &coordinatorError) { coordinatedURL in
            result = Result {
                try copy(coordinatedURL, filename: source.lastPathComponent, policy: policy)
            }
        }
        guard coordinatorError == nil, let result else {
            throw WorkspaceAttachmentDraftFailure.unreadable
        }
        return try result.get()
    }

    private func copy(
        _ source: URL,
        filename: String,
        policy: WorkspaceAttachmentPolicy
    ) throws -> WorkspaceStagedAttachment {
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

        let fileExtension = (filename as NSString).pathExtension
        let mime = UTType(filenameExtension: fileExtension)?.preferredMIMEType ?? "application/octet-stream"
        complete = true
        return WorkspaceStagedAttachment(
            filename: filename,
            contentType: mime,
            byteCount: byteCount,
            fileURL: destination,
            directory: stagingDirectory
        )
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

    let route: WorkspaceHistoryRoute
    private(set) var draft: WorkspaceStagedAttachment?
    private(set) var failure: WorkspaceAttachmentDraftFailure?
    private(set) var isStaging = false
    private(set) var progress: Double?
    private(set) var isReady = false
    private(set) var isQueueing = false
    @ObservationIgnored private var startUpload: StartUpload?
    @ObservationIgnored private var upload: WorkspaceAttachmentUpload?

    typealias StartUpload = @Sendable (WorkspaceStagedAttachment) throws -> WorkspaceAttachmentUpload

    /// Во время выбора, загрузки и после ошибки отправка ждёт готового файла или снятия карточки.
    var hasPendingAttachment: Bool { selection != nil || draft != nil }
    private(set) var isAvailable = false
    private var isInvalidated = false
    private var selection: Selection?
    @ObservationIgnored private var worker: Task<WorkspaceStagedAttachment, Error>?
    private let policy: WorkspaceAttachmentPolicy
    private let stage: Stage

    init(
        route: WorkspaceHistoryRoute,
        policy: WorkspaceAttachmentPolicy,
        stage: @escaping Stage = { try WorkspaceAttachmentStager().stage($0, policy: $1) }
    ) {
        self.route = route
        self.policy = policy
        self.stage = stage
    }

    var canPick: Bool {
        isAvailable && selection == nil && draft == nil
    }

    /// Меняет источник вместе с подпиской истории, которая проверила маршрут.
    func bindUpload(_ startUpload: StartUpload?) {
        self.startUpload = startUpload
    }

    /// Временно блокирует выбор и отправку, сохраняя загрузку и её квитанцию.
    func updateAvailability(_ available: Bool) {
        guard !isInvalidated else { return }
        isAvailable = available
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
            draft = staged
            return staged
        case .failure(is CancellationError):
            return nil
        case let .failure(error):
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
                isReady = true
                return
            case let .failed(failure):
                progress = nil
                self.failure = failure
                return
            case .canceled:
                remove()
                return
            }
        }
        guard draft?.id == staged.id else { return }
        progress = nil
        failure = .uploadFailed
    }

    /// Повтор очереди использует прежнюю квитанцию. Успешная запись передаёт её очереди.
    func send(_ markdown: String) async throws -> String {
        guard isAvailable, isReady, !isQueueing, let draft, let upload else {
            throw WorkspaceTextComposerFailure.unavailable
        }
        isQueueing = true
        defer {
            if self.draft?.id == draft.id { isQueueing = false }
        }
        let id = try await upload.send(markdown)
        if self.draft?.id == draft.id {
            self.upload = nil
            remove()
        }
        return id
    }

    func remove() {
        upload?.cancel()
        upload = nil
        progress = nil
        isReady = false
        isQueueing = false
        selection = nil
        worker?.cancel()
        worker = nil
        isStaging = false
        // После отмены Core не примет эту квитанцию. Открытый дескриптор остаётся у Core.
        draft?.removeCopy()
        draft = nil
        failure = nil
    }

    func invalidate() {
        isInvalidated = true
        isAvailable = false
        startUpload = nil
        remove()
    }
}
