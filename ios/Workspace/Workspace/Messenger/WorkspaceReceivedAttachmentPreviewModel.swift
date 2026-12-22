import AVFoundation
import Foundation
import ImageIO
import UIKit
import Observation
import os
import SwiftUI

/// Метаданные полученного вложения из видимой истории.
struct WorkspaceReceivedAttachment: Identifiable, Equatable, Sendable {
    let id: String
    let displayName: String
    var kind: MobileReceivedAttachmentKind = .file
    var contentType: String? = nil
    // Размер в ссылке заявлен отправителем и не подтверждён скачанным файлом.
    var declaredSizeBytes: UInt64? = nil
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
    let discardFile: @Sendable () -> Void
    private let cleanup: @Sendable () -> Void
    private let released = OSAllocatedUnfairLock(initialState: false)

    init(
        fileURL: URL,
        waitForRevocation: (@Sendable () async -> Void)? = nil,
        discardFile: @escaping @Sendable () -> Void = {},
        release: @escaping @Sendable () -> Void
    ) {
        self.fileURL = fileURL
        self.waitForRevocation = waitForRevocation
        self.discardFile = discardFile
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
    var thumbnailSource: WorkspaceReceivedAttachmentPreviewSource { source }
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

/// Ограничивает число одновременных загрузок и декодирований миниатюр.
private actor WorkspaceThumbnailLimit {
    static let shared = WorkspaceThumbnailLimit()
    private var active = 0
    func acquire() async throws {
        while active >= 2 { try await Task.sleep(nanoseconds: 50_000_000) }
        try Task.checkCancellation()
        active += 1
    }
    func release() { active -= 1 }
}

/// Миниатюра живёт только пока видима соответствующая ссылка в истории.
@MainActor
@Observable
final class WorkspaceReceivedAttachmentThumbnailModel {
    private(set) var image: UIImage?
    private(set) var unavailable = false
    @ObservationIgnored private var load: Task<Void, Never>?
    @ObservationIgnored private var revocation: Task<Void, Never>?
    @ObservationIgnored private var lease: WorkspaceReceivedAttachmentLease?
    private var attempt: UUID?
    @ObservationIgnored var didChange: (() -> Void)?

    func start(target: WorkspaceReceivedAttachmentTarget, source: WorkspaceReceivedAttachmentPreviewSource, video: Bool = false) {
        stop()
        let id = UUID()
        attempt = id
        if let wait = source.waitForRevocation { observe(id: id) { await wait(target) } }
        load = Task { [weak self] in
            do {
                try await WorkspaceThumbnailLimit.shared.acquire()
                defer { Task { await WorkspaceThumbnailLimit.shared.release() } }
                let lease = try await source.acquire(target)
                guard !Task.isCancelled, let self, self.attempt == id else {
                    lease.release()
                    return
                }
                guard lease.fileURL.isFileURL, (lease.fileURL.host ?? "").isEmpty else {
                    lease.release()
                    return
                }
                self.lease = lease
                if let wait = lease.waitForRevocation { self.observe(id: id, wait: wait) }
                let url = lease.fileURL
                let decoded: UIImage?
                if video {
                    let generator = AVAssetImageGenerator(asset: AVURLAsset(url: url))
                    generator.appliesPreferredTrackTransform = true
                    generator.maximumSize = CGSize(width: 640, height: 640)
                    let frame = Task { try? await generator.image(at: .zero).image }
                    let cgImage = await withTaskCancellationHandler {
                        await frame.value
                    } onCancel: {
                        frame.cancel()
                        generator.cancelAllCGImageGeneration()
                    }
                    decoded = cgImage.map { UIImage(cgImage: $0) }
                } else {
                decoded = await Task.detached(priority: .utility) { () -> UIImage? in
                    guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
                          let thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                            kCGImageSourceCreateThumbnailFromImageAlways: true,
                            kCGImageSourceCreateThumbnailWithTransform: true,
                            kCGImageSourceThumbnailMaxPixelSize: 640,
                            kCGImageSourceShouldCacheImmediately: true
                          ] as CFDictionary) else { return nil }
                    return UIImage(cgImage: thumbnail)
                }.value
                }
                guard !Task.isCancelled, self.attempt == id else { return }
                lease.discardFile()
                self.image = decoded
                self.didChange?()
                if decoded == nil {
                    self.stop()
                    self.unavailable = true
                }
            } catch {
                guard let self, self.attempt == id else { return }
                let wasCancelled = Task.isCancelled
                self.stop()
                if !wasCancelled { self.unavailable = true }
            }
        }
    }
    private func observe(id: UUID, wait: @escaping @Sendable () async -> Void) {
        revocation?.cancel()
        revocation = Task { [weak self] in
            await wait()
            guard !Task.isCancelled, self?.attempt == id else { return }
            self?.stop()
            self?.didChange?()
        }
    }
    func stop() {
        attempt = nil
        image = nil
        unavailable = false
        load?.cancel()
        load = nil
        revocation?.cancel()
        revocation = nil
        lease?.release()
        lease = nil
    }
    deinit {
        load?.cancel()
        revocation?.cancel()
        lease?.release()
    }
}

/// Ключ включает маршрут и поколение сессии через target.
struct WorkspaceInlineMediaKey: Hashable {
    let target: WorkspaceReceivedAttachmentTarget
    let video: Bool
}

/// Кэш принадлежит экрану истории и хранит только уменьшенные изображения.
@MainActor
@Observable
final class WorkspaceInlineMediaCache {
    @ObservationIgnored private var entries: [WorkspaceInlineMediaKey: WorkspaceReceivedAttachmentThumbnailModel] = [:]
    @ObservationIgnored private var order: [WorkspaceInlineMediaKey] = []
    @ObservationIgnored private var active: Set<WorkspaceReceivedAttachmentTarget> = []
    @ObservationIgnored private var allowed: Set<WorkspaceReceivedAttachmentTarget> = []
    @ObservationIgnored private let budget: Int

    init(budget: Int = 16 * 1024 * 1024) { self.budget = budget }

    /// Возвращает общую попытку загрузки для всех строк с этим ключом.
    func peek(_ key: WorkspaceInlineMediaKey) -> WorkspaceReceivedAttachmentThumbnailModel? {
        guard allowed.contains(key.target) else { return nil }
        return entries[key]
    }

    /// Отмечает ссылки рядом с окном прокрутки.
    func setActive(_ targets: Set<WorkspaceReceivedAttachmentTarget>) {
        active = targets
        trim()
    }

    /// Возвращает общую попытку загрузки для всех строк с этим ключом.
    func model(_ key: WorkspaceInlineMediaKey, source: WorkspaceReceivedAttachmentPreviewSource) -> WorkspaceReceivedAttachmentThumbnailModel? {
        guard allowed.contains(key.target) else { return nil }
        if let model = entries[key] {
            order.removeAll { $0 == key }
            order.append(key)
            return model
        }
        while order.count >= 64, let oldest = order.first(where: { !active.contains($0.target) }) { remove(oldest) }
        guard order.count < 64 else { return nil }
        let model = WorkspaceReceivedAttachmentThumbnailModel()
        entries[key] = model
        order.append(key)
        model.didChange = { [weak self] in self?.trim() }
        model.start(target: key.target, source: source, video: key.video)
        return model
    }

    /// Ограничивает хранение невидимых изображений. Видимые остаются до ухода с экрана.
    private func trim() {
        func cost(_ key: WorkspaceInlineMediaKey) -> Int {
            guard let image = entries[key]?.image?.cgImage else { return 0 }
            return image.bytesPerRow * image.height
        }
        var total = order.filter { !active.contains($0.target) }.reduce(0) { $0 + cost($1) }
        while total > budget, let oldest = order.first(where: { !active.contains($0.target) }) {
            total -= cost(oldest)
            remove(oldest)
        }
    }

    /// Останавливает загрузку и наблюдение за доступом.
    private func remove(_ key: WorkspaceInlineMediaKey) {
        entries.removeValue(forKey: key)?.stop()
        order.removeAll { $0 == key }
    }

    /// Отменяет незавершённые загрузки за пределами окна подготовки.
    func cancelUnneededLoads(_ nearby: Set<WorkspaceReceivedAttachmentTarget>) {
        for key in order where !nearby.contains(key.target) && entries[key]?.image == nil {
            remove(key)
        }
    }

    /// Удаляет неудачную попытку перед повтором.
    func removeForRetry(_ key: WorkspaceInlineMediaKey) { remove(key) }

    /// Удаляет записи исчезнувших ссылок, сохраняя миниатюры при прокрутке.
    func synchronize(_ targets: Set<WorkspaceReceivedAttachmentTarget>) {
        allowed = targets
        for key in order where !targets.contains(key.target) { remove(key) }
    }

    /// Закрывает все копии при уходе с экрана или потере доступа.
    func clear() {
        allowed = []
        active = []
        for key in order { remove(key) }
    }

    /// При нехватке памяти освобождает удержанные миниатюры.
    func memoryWarning() {
        for key in order where !active.contains(key.target) { remove(key) }
    }
}

private struct WorkspaceInlineMediaCacheKey: EnvironmentKey {
    static let defaultValue: WorkspaceInlineMediaCache? = nil
}

extension EnvironmentValues {
    var workspaceInlineMediaCache: WorkspaceInlineMediaCache? {
        get { self[WorkspaceInlineMediaCacheKey.self] }
        set { self[WorkspaceInlineMediaCacheKey.self] = newValue }
    }
}
