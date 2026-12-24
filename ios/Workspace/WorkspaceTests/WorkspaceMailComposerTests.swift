import XCTest
@testable import Workspace

@MainActor
final class WorkspaceMailComposerTests: XCTestCase {
    /// Адреса превращаются в чипы без повторов и сохраняются вместе с темой.
    func testRecipientsAndSave() async {
        let recorder = ComposerRecorder()
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        model.inputs[.to] = "one@example.org, ONE@example.org, two@example.org"
        model.commit(.to)
        model.fields.form.subject = "Review"
        XCTAssertEqual(model.fields.form.to, ["one@example.org", "two@example.org"])
        let saved = await model.save()
        XCTAssertTrue(saved)
        let calls = await recorder.saves
        XCTAssertEqual(calls.count, 1)
        XCTAssertEqual(calls.first?.form.subject, "Review")
        model.stop()
    }

    /// Отправка использует последнюю подтверждённую редакцию.
    func testSendSavesLatestFields() async {
        let recorder = ComposerRecorder()
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        model.inputs[.bcc] = "hidden@example.org"
        model.fields.form.body = "Hello"
        let sent = await model.send()
        XCTAssertTrue(sent)
        let events = await recorder.events
        XCTAssertEqual(events, ["save", "send"])
        let fields = await recorder.saves.last
        XCTAssertEqual(fields?.form.bcc, ["hidden@example.org"])
        model.stop()
    }

    /// Ошибка сохранения не позволяет отправить неподтверждённое письмо.
    func testSaveFailurePreventsSending() async {
        let recorder = ComposerRecorder(failSave: true)
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        model.inputs[.to] = "one@example.org"
        model.fields.form.body = "Hello"
        let sent = await model.send()
        XCTAssertFalse(sent)
        let events = await recorder.events
        XCTAssertEqual(events, ["save"])
        XCTAssertNotNil(model.error)
        model.stop()
    }

    /// Ссылки файлов сохраняются и удаляются вместе с редакцией.
    func testAttachmentLifecycle() async {
        let recorder = ComposerRecorder()
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        await model.addFile(name: "report.pdf", bytes: Data([1, 2]))
        XCTAssertEqual(model.fields.attachmentUrns, ["urn:file:1"])
        XCTAssertEqual(model.attachments.first?.name, "report.pdf")
        model.removeFile("urn:file:1")
        XCTAssertTrue(model.fields.attachmentUrns.isEmpty)
        model.stop()
    }

    /// Автосохранение не завершает ввод адреса, даже если его префикс похож на адрес.
    func testSaveDoesNotCommitPartialAddress() async {
        let recorder = ComposerRecorder()
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        model.inputs[.to] = "user@corp.co"
        let saved = await model.save()
        XCTAssertTrue(saved)
        XCTAssertEqual(model.inputs[.to], "user@corp.co")
        XCTAssertTrue(model.recipients(.to).isEmpty)
        model.inputs[.to] = "user@corp.com"
        model.fields.form.body = "Hello"
        let sent = await model.send()
        XCTAssertTrue(sent)
        let latest = await recorder.saves.last
        XCTAssertEqual(latest?.form.to, ["user@corp.com"])
        model.stop()
    }

    /// Пустое тело и неразрешённая ошибка вложения блокируют отправку.
    func testSendRequiresBodyAndResolvedUploads() async {
        let recorder = ComposerRecorder()
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        model.inputs[.to] = "one@example.org"
        XCTAssertFalse(model.canSend)
        model.fields.form.body = "Hello"
        XCTAssertTrue(model.canSend)
        model.reportUploadError()
        XCTAssertFalse(model.canSend)
        model.acknowledgeUploadError()
        XCTAssertTrue(model.canSend)
        model.stop()
    }

    /// Удаление ждёт первую запись и использует её версию.
    func testDiscardWaitsForFirstSave() async {
        let recorder = ComposerRecorder(delay: true)
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        model.fields.form.body = "Hello"
        let saving = Task { await model.save() }
        while !(await recorder.started) { await Task.yield() }
        let discarded = await model.finish(discard: true)
        _ = await saving.value
        XCTAssertTrue(discarded)
        let events = await recorder.events
        XCTAssertEqual(events, ["save", "delete"])
        model.stop()
    }


    /// Конфликт оставляет исходный черновик и сохраняет правки под новым UUID.
    func testConflictCanSaveAsNewWithoutDeletingOriginal() async {
        let recorder = ComposerRecorder(conflictOnce: true)
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        let original = model.id
        model.fields.form.body = "Local edit"
        let first = await model.save()
        XCTAssertFalse(first)
        XCTAssertTrue(model.conflict)
        let saved = await model.saveAsNew()
        XCTAssertTrue(saved)
        XCTAssertNotEqual(model.id, original)
        let events = await recorder.events
        XCTAssertEqual(events, ["save", "save"])
        model.stop()
    }


    /// Закрытие с сохранением ждёт автосохранение и оставляет форму при конфликте.
    func testSaveAndCloseWaitsForConflict() async {
        let recorder = ComposerRecorder(delay: true, conflictOnce: true)
        let model = WorkspaceMailComposerModel(source: recorder.source, mailbox: "box", entry: .new)
        await model.initialize()
        model.fields.form.body = "Local edit"
        let saving = Task { await model.save() }
        while !(await recorder.started) { await Task.yield() }
        let closed = await model.finish(discard: false)
        _ = await saving.value
        XCTAssertFalse(closed)
        XCTAssertTrue(model.conflict)
        XCTAssertEqual(model.fields.form.body, "Local edit")
        let events = await recorder.events
        XCTAssertEqual(events, ["save"])
        model.stop()
    }

}

/// Запоминает порядок операций без сети.
private actor ComposerRecorder {
    var saves: [WorkspaceMailComposeFields] = []
    var events: [String] = []
    let failSave: Bool
    let delay: Bool
    let conflictOnce: Bool
    var started = false

    init(failSave: Bool = false, delay: Bool = false, conflictOnce: Bool = false) {
        self.failSave = failSave
        self.delay = delay
        self.conflictOnce = conflictOnce
    }

    nonisolated var source: WorkspaceMailComposerSource {
        .init(
            load: { _, _ in throw WorkspaceMailSourceError.notFound },
            reply: { _, _, _ in throw WorkspaceMailSourceError.unavailable },
            upload: { _, _, _ in "urn:file:1" },
            save: { box, id, fields, _ in try await self.save(box, id, fields) },
            send: { _, _, _ in await self.sent() },
            delete: { _, _, _ in await self.deleted() }
        )
    }

    func save(_ box: String, _ id: String, _ fields: WorkspaceMailComposeFields) async throws -> WorkspaceMailComposeDraft {
        events.append("save")
        started = true
        if delay { try await Task.sleep(nanoseconds: 150_000_000) }
        if conflictOnce && events.count == 1 { throw MobileMailError.Conflict }
        if failSave { throw WorkspaceMailSourceError.unavailable }
        saves.append(fields)
        return .init(id: id, mailbox: box, fields: fields)
    }

    func sent() { events.append("send") }
    func deleted() { events.append("delete") }
}
