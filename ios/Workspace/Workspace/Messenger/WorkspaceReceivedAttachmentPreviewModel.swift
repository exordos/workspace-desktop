import Foundation
import Observation
import os

/// Метаданные полученного вложения из видимой истории.
struct WorkspaceReceivedAttachment: Identifiable, Equatable, Sendable {
    let id: String
    let displayName: String
}

/// Запрос относится к одной ссылке в видимом сообщении текущей сессии.
struct WorkspaceReceivedAttachmentTarget: Hashable, Sendable {
    let route: WorkspaceHistoryRoute
    let messageID: String
    let referenceID: String
}

/// Источник передаёт проверенную локальную копию и снимает её после освобождения разрешения.
final class WorkspaceReceivedAttachmentLease: Sendable {
    let fileURL: URL
    let waitForRevocation: (@Sendable () async -> Void)?
    private let cleanup: @Sendable () -> Void
    private let released = OSAllocatedUnfairLock(initialState: false)

    init(
        fileURL: URL,
        waitForRevocation: (@Sendable () async -> Void)? = nil,
        release: @escaping @Sendable () -> Void
    ) {
        self.fileURL = fileURL
        self.waitForRevocation = waitForRevocation
        cleanup = release
    }

    /// Повторное закрытие и освобождение последней ссылки вызывают очистку один раз.
    func release() {
        let shouldClean = released.withLock { released in
            guard !released else { return false }
            released = true
            return true
        }
        if shouldClean { cleanup() }
    }

    deinit { release() }
}

/// Ожидание наблюдает отзыв точной ссылки, включая уже произошедший отзыв, и поддерживает отмену.
struct WorkspaceReceivedAttachmentPreviewSource: Sendable {
    let acquire: @Sendable (WorkspaceReceivedAttachmentTarget) async throws -> WorkspaceReceivedAttachmentLease
    var waitForRevocation: (@Sendable (WorkspaceReceivedAttachmentTarget) async -> Void)? = nil
}

/// Одно открытие владеет загрузкой, наблюдением доступа и локальным файлом.
@MainActor
@Observable
final class WorkspaceReceivedAttachmentPreviewModel {
    struct Presentation: Identifiable, Equatable {
        enum Phase: Equatable {
            case loading
            case ready(URL)
            case failed
        }

        let id: UUID
        let target: WorkspaceReceivedAttachmentTarget
        var phase: Phase
    }

    private let route: WorkspaceHistoryRoute
    private let source: WorkspaceReceivedAttachmentPreviewSource
    @ObservationIgnored private var load: Task<Void, Never>?
    @ObservationIgnored private var revocation: Task<Void, Never>?
    @ObservationIgnored private var lease: WorkspaceReceivedAttachmentLease?
    @ObservationIgnored private var visibleTargets: Set<WorkspaceReceivedAttachmentTarget> = []
    private(set) var hasAccess = false
    private(set) var presentation: Presentation?

    init(route: WorkspaceHistoryRoute, source: WorkspaceReceivedAttachmentPreviewSource) {
        self.route = route
        self.source = source
    }

    /// Закрывает просмотр сразу, как только история теряет доступ.
    func setAccess(_ allowed: Bool) {
        hasAccess = allowed
        if !allowed { close() }
    }

    /// При редактировании или удалении сообщения прежняя ссылка больше не открывается.
    func synchronize(visibleTargets: Set<WorkspaceReceivedAttachmentTarget>) {
        self.visibleTargets = visibleTargets
        if let target = presentation?.target, !visibleTargets.contains(target) {
            close()
        }
    }

    /// Запрашивает копию только для ссылки видимой истории своего маршрута.
    func open(_ target: WorkspaceReceivedAttachmentTarget) {
        guard hasAccess, target.route == route, visibleTargets.contains(target),
              presentation == nil else { return }

        let id = UUID()
        presentation = .init(id: id, target: target, phase: .loading)
        if let wait = source.waitForRevocation {
            observeRevocation(id) { await wait(target) }
        }
        load = Task { [weak self, source] in
            do {
                let lease = try await source.acquire(target)
                guard !Task.isCancelled, let self else {
                    lease.release()
                    return
                }
                self.accept(lease, for: id)
            } catch {
                guard !Task.isCancelled, let self, self.presentation?.id == id else { return }
                self.presentation?.phase = .failed
            }
        }
    }

    /// Наблюдает отзыв допущенной копии, включая отзыв между загрузкой и началом наблюдения.
    private func observeRevocation(_ id: UUID, wait: @escaping @Sendable () async -> Void) {
        revocation?.cancel()
        revocation = Task { [weak self] in
            await wait()
            guard !Task.isCancelled else { return }
            self?.close(id)
        }
    }

    /// Старое окно не может закрыть уже открытый просмотр.
    func close(_ id: UUID? = nil) {
        guard id == nil || presentation?.id == id else { return }
        presentation = nil
        load?.cancel()
        load = nil
        revocation?.cancel()
        revocation = nil
        lease?.release()
        lease = nil
    }

    /// Принимает только локальный файл текущей попытки.
    private func accept(_ lease: WorkspaceReceivedAttachmentLease, for id: UUID) {
        guard presentation?.id == id else {
            lease.release()
            return
        }
        let url = lease.fileURL
        guard url.isFileURL, (url.host ?? "").isEmpty else {
            lease.release()
            presentation?.phase = .failed
            return
        }
        self.lease = lease
        if let wait = lease.waitForRevocation { observeRevocation(id, wait: wait) }
        presentation?.phase = .ready(url)
    }

    deinit {
        load?.cancel()
        revocation?.cancel()
        lease?.release()
    }
}
