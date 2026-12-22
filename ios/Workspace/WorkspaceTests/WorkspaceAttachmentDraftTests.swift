import AVFoundation
import Foundation
import ImageIO
import UniformTypeIdentifiers
import UIKit
import XCTest
@testable import Workspace

@MainActor
final class WorkspaceAttachmentDraftTests: XCTestCase {
    func testExactLimitStagesPrivateCopyAndRemoveDeletesIt() async throws {
        let files = try Fixture()
        let bytes = Data("report".utf8)
        let source = try files.source(named: "report.txt", bytes: bytes)
        let model = readyModel(files, maxBytes: UInt64(bytes.count))
        let selection = try XCTUnwrap(model.beginSelection())
        await model.stageSelection(source, selection: selection)

        let staged = try XCTUnwrap(model.draft)
        XCTAssertEqual(staged.filename, "report.txt")
        XCTAssertEqual(staged.contentType, "text/plain")
        XCTAssertNil(staged.dimensions)
        XCTAssertEqual(staged.byteCount, UInt64(bytes.count))
        XCTAssertEqual(try Data(contentsOf: staged.fileURL), bytes)
        XCTAssertEqual(try files.stagingEntries().count, 1)
        XCTAssertFalse(model.canPick)

        model.remove()

        XCTAssertTrue(model.canPick)
        XCTAssertNil(model.draft)
        XCTAssertTrue(try files.stagingEntries().isEmpty)
        XCTAssertEqual(try Data(contentsOf: source), bytes)
    }

    func testRotatedPhotoStagesDisplayDimensionsWithoutChangingBytes() async throws {
        let files = try Fixture()
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let image = UIGraphicsImageRenderer(size: CGSize(width: 32, height: 16), format: format)
            .image { context in
                UIColor.red.setFill()
                context.fill(CGRect(x: 0, y: 0, width: 32, height: 16))
            }
        let data = NSMutableData()
        let destination = try XCTUnwrap(
            CGImageDestinationCreateWithData(data, UTType.jpeg.identifier as CFString, 1, nil)
        )
        CGImageDestinationAddImage(
            destination, try XCTUnwrap(image.cgImage),
            [kCGImagePropertyOrientation as String: CGImagePropertyOrientation.right.rawValue] as CFDictionary
        )
        XCTAssertTrue(CGImageDestinationFinalize(destination))
        let bytes = data as Data
        let source = try files.source(named: "portrait.jpg", bytes: bytes)
        let staged = try await files.stager.stage(source, policy: .init(maxBytes: UInt64(bytes.count)))
        XCTAssertEqual(staged.dimensions?.width, 16)
        XCTAssertEqual(staged.dimensions?.height, 32)
        XCTAssertEqual(try Data(contentsOf: staged.fileURL), bytes)
    }

    func testVideoStagesDisplayDimensionsFromRotatedTrack() async throws {
        let files = try Fixture()
        let source = files.root.appendingPathComponent("portrait.mov")
        let writer = try AVAssetWriter(outputURL: source, fileType: .mov)
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: 64,
            AVVideoHeightKey: 32,
        ])
        input.transform = CGAffineTransform(translationX: 32, y: 0).rotated(by: .pi / 2)
        let frames = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: 64,
            kCVPixelBufferHeightKey as String: 32,
        ])
        writer.add(input)
        guard writer.startWriting() else { return XCTFail("Не удалось создать видео: \(String(describing: writer.error))") }
        writer.startSession(atSourceTime: .zero)
        let pool = try XCTUnwrap(frames.pixelBufferPool)
        var frame: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferPoolCreatePixelBuffer(nil, pool, &frame), kCVReturnSuccess)
        XCTAssertTrue(frames.append(try XCTUnwrap(frame), withPresentationTime: .zero))
        writer.endSession(atSourceTime: CMTime(value: 1, timescale: 30))
        input.markAsFinished()
        await writer.finishWriting()
        XCTAssertEqual(writer.status, .completed)

        let staged = try await files.stager.stage(source, policy: .init(maxBytes: 1024 * 1024))
        XCTAssertEqual(staged.dimensions?.width, 32)
        XCTAssertEqual(staged.dimensions?.height, 64)
    }

    func testOversizeDuringCopyClearsPartialStagingAndAllowsRetry() async throws {
        let files = try Fixture()
        let maxBytes = 70 * 1024
        let source = try files.source(named: "large.data", bytes: Data(repeating: 65, count: maxBytes + 1))
        let model = readyModel(files, maxBytes: UInt64(maxBytes))
        let selection = try XCTUnwrap(model.beginSelection())

        await model.stageSelection(source, selection: selection)

        XCTAssertEqual(model.failure, .tooLarge)
        XCTAssertNil(model.draft)
        XCTAssertTrue(try files.stagingEntries().isEmpty)
        XCTAssertTrue(model.hasPendingAttachment)
        XCTAssertFalse(model.canPick)
        model.removeFirst()
        let small = try files.source(named: "small.data", bytes: Data([65]))
        let retry = try XCTUnwrap(model.beginSelection())
        await model.stageSelection(small, selection: retry)
        XCTAssertNil(model.failure)
        XCTAssertEqual(model.draft?.byteCount, 1)
    }

    func testRejectsSymlinkWithoutReadingItsTarget() async throws {
        let files = try Fixture()
        let target = try files.source(named: "target.txt", bytes: Data([65]))
        let symlink = files.root.appendingPathComponent("link.txt")
        try FileManager.default.createSymbolicLink(at: symlink, withDestinationURL: target)
        let model = readyModel(files, maxBytes: 16)

        let selection = try XCTUnwrap(model.beginSelection())
        await model.stageSelection(symlink, selection: selection)

        XCTAssertEqual(model.failure, .unsupported)
        XCTAssertNil(model.draft)
        XCTAssertTrue(try files.stagingEntries().isEmpty)
    }

    func testCancellingNativeSelectionIgnoresLateCallback() async throws {
        let files = try Fixture()
        let source = try files.source(named: "unused.txt", bytes: Data([65]))
        let model = readyModel(files, maxBytes: 16)
        let cancelled = try XCTUnwrap(model.beginSelection())
        model.cancelSelection(cancelled)
        let current = try XCTUnwrap(model.beginSelection())

        await model.stageSelection(source, selection: cancelled)
        model.selectionFailed(cancelled)

        XCTAssertNil(model.failure)
        XCTAssertNil(model.draft)
        XCTAssertTrue(try files.stagingEntries().isEmpty)
        XCTAssertTrue(model.isCurrentSelection(current))
    }

    func testCancelDuringCopyPreservesNextSelectionAndDisposesLateCopy() async throws {
        let files = try Fixture()
        let source = try files.source(named: "old.txt", bytes: Data([65]))
        let gate = ReturnGate()
        let stager = files.stager
        let model = WorkspaceAttachmentDraftModel(route: route(), policy: .init(maxBytes: 16)) { url, policy in
            let staged = try await stager.stage(url, policy: policy)
            await gate.hold()
            return staged
        }
        model.updateAvailability(true)

        let selection = try XCTUnwrap(model.beginSelection())
        let oldOperation = Task { await model.stageSelection(source, selection: selection) }
        await waitForCopy(gate)
        XCTAssertTrue(model.isStaging)
        model.remove()
        let next = try XCTUnwrap(model.beginSelection())

        await gate.release()
        await oldOperation.value

        XCTAssertTrue(model.isCurrentSelection(next))
        XCTAssertNil(model.draft)
        XCTAssertNil(model.failure)
        XCTAssertTrue(try files.stagingEntries().isEmpty)
    }

    func testLateCopyFromFirstOwnerDoesNotAlterNewDraftAfterReturning() async throws {
        let files = try Fixture()
        let oldSource = try files.source(named: "old.txt", bytes: Data([65]))
        let currentSource = try files.source(named: "current.txt", bytes: Data([66]))
        let gate = ReturnGate()
        let stager = files.stager
        let oldA = WorkspaceAttachmentDraftModel(route: route(), policy: .init(maxBytes: 16)) { url, policy in
            let staged = try await stager.stage(url, policy: policy)
            await gate.hold()
            return staged
        }
        oldA.updateAvailability(true)
        let original = try XCTUnwrap(oldA.beginSelection())
        let oldOperation = Task { await oldA.stageSelection(oldSource, selection: original) }
        await waitForCopy(gate)

        oldA.invalidate()
        let b = readyModel(files, generation: 2, accountID: "B", maxBytes: 16)
        XCTAssertNotEqual(b.route, oldA.route)
        b.invalidate()
        let newA = readyModel(files, generation: 3, maxBytes: 16)
        let current = try XCTUnwrap(newA.beginSelection())
        await newA.stageSelection(currentSource, selection: current)

        await gate.release()
        await oldOperation.value

        XCTAssertNil(oldA.draft)
        XCTAssertFalse(oldA.canPick)
        XCTAssertNil(b.draft)
        XCTAssertEqual(newA.draft?.filename, "current.txt")
        XCTAssertEqual(try files.stagingEntries().count, 1)
        newA.invalidate()
        XCTAssertTrue(try files.stagingEntries().isEmpty)
    }

    func testQueueFailureKeepsReceiptAndFileOnlyRetryClearsDraft() async throws {
        let files = try Fixture()
        let source = try files.source(named: "receipt.txt", bytes: Data([65]))
        let model = readyModel(files, maxBytes: 16)
        let composer = WorkspaceTextComposerModel(route: model.route)
        composer.updateAvailability(.ready)
        let receipt = QueueReceipt()
        model.bindUpload { _ in
            .init(next: { .ready }, cancel: {}, send: { try await receipt.send($0) })
        }

        let selection = try XCTUnwrap(model.beginSelection())
        await model.stageSelection(source, selection: selection)
        XCTAssertTrue(model.isReady)
        let id = try XCTUnwrap(model.draft?.id)
        await composer.submit(includesAttachment: true, sendText: model.send)

        XCTAssertEqual(composer.failure, .queueWriteFailed)
        XCTAssertEqual(model.draft?.id, id)
        XCTAssertTrue(model.isReady)

        await composer.submit(includesAttachment: true, sendText: model.send)

        XCTAssertNil(composer.failure)
        XCTAssertNil(model.draft)
        XCTAssertTrue(try files.stagingEntries().isEmpty)
        let payloads = await receipt.payloads
        XCTAssertEqual(payloads, ["", ""])
    }

    func testLateUploadReadyDoesNotRestoreRemovedAttachment() async throws {
        let files = try Fixture()
        let source = try files.source(named: "cancel.txt", bytes: Data([65]))
        let model = readyModel(files, maxBytes: 16)
        let gate = ReturnGate()
        model.bindUpload { _ in
            .init(next: { await gate.hold(); return .ready }, cancel: {}, send: { _ in "unexpected" })
        }
        let selection = try XCTUnwrap(model.beginSelection())
        let oldOperation = Task { await model.stageSelection(source, selection: selection) }
        await waitForCopy(gate)
        XCTAssertEqual(model.progress, 0)
        model.remove()
        let next = try XCTUnwrap(model.beginSelection())
        await gate.release()
        await oldOperation.value

        XCTAssertTrue(model.isCurrentSelection(next))
        XCTAssertNil(model.draft)
        XCTAssertFalse(model.isReady)
        XCTAssertTrue(try files.stagingEntries().isEmpty)
    }

    func testFailedFirstCardCanBeRemovedWithoutDiscardingOtherCopies() async throws {
        let files = try Fixture()
        let bad = try files.source(named: "large.data", bytes: Data(repeating: 65, count: 17))
        let good = try files.source(named: "good.data", bytes: Data([66]))
        let model = readyModel(files, maxBytes: 16)
        model.bindUpload { _ in
            .init(next: { .ready }, cancel: {}, send: { _ in "queued" })
        }
        let selection = try XCTUnwrap(model.beginSelection())
        await model.stageSelections([bad, good], selection: selection)
        for _ in 0..<100 where model.additional.first?.isReady != true {
            try await Task.sleep(for: .milliseconds(10))
        }
        let child = try XCTUnwrap(model.additional.first)
        let copy = try XCTUnwrap(child.draft?.fileURL)
        XCTAssertEqual(model.failure, .tooLarge)
        XCTAssertTrue(model.hasPendingAttachment)
        XCTAssertFalse(model.canPick)
        model.removeFirst()
        XCTAssertTrue(model.isReady)
        XCTAssertTrue(FileManager.default.fileExists(atPath: copy.path))
        let sent = try await model.send("caption")
        XCTAssertEqual(sent, "queued")
        XCTAssertFalse(FileManager.default.fileExists(atPath: copy.path))
    }

    private func waitForCopy(_ gate: ReturnGate) async {
        let clock = ContinuousClock()
        let end = clock.now + .seconds(3)
        while clock.now < end {
            if await gate.isHolding { return }
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("Timed out waiting for the synthetic staged copy.")
    }

    private func readyModel(
        _ files: Fixture,
        generation: UInt64 = 1,
        accountID: String = "A",
        maxBytes: UInt64
    ) -> WorkspaceAttachmentDraftModel {
        let stager = files.stager
        let model = WorkspaceAttachmentDraftModel(
            route: route(generation: generation, accountID: accountID),
            policy: .init(maxBytes: maxBytes),
            stage: { try await stager.stage($0, policy: $1) }
        )
        model.updateAvailability(true)
        return model
    }

    private func route(generation: UInt64 = 1, accountID: String = "A") -> WorkspaceHistoryRoute {
        .init(
            scopeID: .init(owner: .init(
                accountID: accountID,
                organizationID: "organization",
                server: "https://example.test",
                projectID: "project",
                userID: "user"
            ), generation: generation),
            chatID: .init(rawValue: "chat")
        )
    }
}

private final class Fixture {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let stager: WorkspaceAttachmentStager

    init() throws {
        let directory = root.appendingPathComponent("staging")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        stager = WorkspaceAttachmentStager(directory: directory)
    }

    deinit {
        try? FileManager.default.removeItem(at: root)
    }

    func source(named name: String, bytes: Data) throws -> URL {
        let source = root.appendingPathComponent(name)
        try bytes.write(to: source)
        return source
    }

    func stagingEntries() throws -> [URL] {
        try FileManager.default.contentsOfDirectory(at: stager.directory, includingPropertiesForKeys: nil)
    }
}

/// Имитирует провайдер, который завершает работу только после отмены операции.
private actor ReturnGate {
    private var continuation: CheckedContinuation<Void, Never>?
    private var released = false

    var isHolding: Bool { continuation != nil }

    func hold() async {
        guard !released else { return }
        await withCheckedContinuation { continuation = $0 }
    }

    func release() {
        released = true
        continuation?.resume()
        continuation = nil
    }
}

/// Первая запись падает до приёма в очередь. Повтор получает ту же квитанцию.
private actor QueueReceipt {
    private(set) var payloads: [String] = []

    func send(_ markdown: String) throws -> String {
        payloads.append(markdown)
        if payloads.count == 1 { throw WorkspaceTextComposerFailure.queueWriteFailed }
        return "queued"
    }
}
