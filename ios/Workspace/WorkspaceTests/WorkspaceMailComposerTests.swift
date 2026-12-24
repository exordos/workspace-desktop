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
}

/// Запоминает порядок операций без сети.
private actor ComposerRecorder {
    var saves: [WorkspaceMailComposeFields] = []
    var events: [String] = []
    let failSave: Bool

    init(failSave: Bool = false) { self.failSave = failSave }

    nonisolated var source: WorkspaceMailComposerSource {
        .init(
            load: { _, _ in throw WorkspaceMailSourceError.notFound },
            reply: { _, _, _ in throw WorkspaceMailSourceError.unavailable },
            upload: { _, _, _ in "urn:file:1" },
            save: { box, id, fields, _ in try await self.save(box, id, fields) },
            send: { _, _, _ in await self.sent() },
            delete: { _, _, _ in }
        )
    }

    func save(_ box: String, _ id: String, _ fields: WorkspaceMailComposeFields) throws -> WorkspaceMailComposeDraft {
        events.append("save")
        if failSave { throw WorkspaceMailSourceError.unavailable }
        saves.append(fields)
        return .init(id: id, mailbox: box, fields: fields)
    }

    func sent() { events.append("send") }
}
