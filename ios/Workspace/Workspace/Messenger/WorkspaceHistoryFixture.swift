#if DEBUG
import SwiftUI
import UniformTypeIdentifiers

/// Начинает проверку в каталоге, не открывая рабочий профиль.
struct WorkspaceHistoryFixture: View {
    var body: some View {
        let scope = WorkspaceSignedInScope(
            context: .init(
                accountId: "history-fixture",
                organizationId: "history-fixture",
                server: "https://workspace.example",
                projectId: "design",
                userId: "example-user"
            ),
            generation: 1,
            projectName: "Design"
        )
        if ProcessInfo.processInfo.arguments.contains("--history-fixture-call-cards") {
            let route = WorkspaceHistoryRoute(scopeID: scope.id, chatID: .init(rawValue: "fixture-1"))
            NavigationStack {
                WorkspaceHistoryScreen(route: route, title: "Design team", source: .fixture(route: route))
            }
            .preferredColorScheme(.dark)
        } else {
            WorkspaceSignedInContent(
                scope: scope,
                chatSource: .fixture(scopeID: scope.id),
                historySource: {
                    .fixture(
                        route: $0,
                        initialFailure: ProcessInfo.processInfo.arguments.contains("--history-fixture-retry"),
                        attachments: ProcessInfo.processInfo.arguments.contains("--history-fixture-attachments"),
                        receivedAttachments: ProcessInfo.processInfo.arguments.contains("--history-fixture-received-attachment"),
                        bubbles: ProcessInfo.processInfo.arguments.contains("--history-fixture-bubbles"),
                        delayedPages: ProcessInfo.processInfo.arguments.contains("--history-fixture-delayed-pages")
                    )
                },
                sections: [.messenger, .profile]
            )
        }
    }
}

extension WorkspaceHistorySource {
    /// Первый чат содержит две страницы, второй подтверждает пустую историю.
    static func fixture(
        route: WorkspaceHistoryRoute,
        initialFailure: Bool = false,
        attachments: Bool = false,
        receivedAttachments: Bool = false,
        bubbles: Bool = false,
        delayedPages: Bool = false
    ) -> Self {
        let policy: WorkspaceAttachmentPolicy? = attachments ? .init(maxBytes: 25 * 1024 * 1024) : nil
        return Self(attachmentPolicy: policy) {
            let fixture = HistoryFixtureFeed(route: route, receivedAttachments: receivedAttachments, bubbles: bubbles, delayedPages: delayedPages)
            await fixture.start(failed: initialFailure)
            let startUpload: WorkspaceAttachmentDraftModel.StartUpload?
            if attachments {
                startUpload = { staged in HistoryFixtureUpload.start(staged, destination: fixture) }
            } else {
                startUpload = nil
            }
            let openQuote: (@Sendable (String, String?) async throws -> WorkspaceHistoryRow)?
            if bubbles {
                openQuote = { id, quotedID in try await fixture.openQuote(id, quotedID: quotedID) }
            } else {
                openQuote = nil
            }
            let draft = FixtureQuoteDraftStore()
            let textDraft: WorkspaceTextDraftSource? = bubbles ? .init(
                load: { completion in
                    let value = draft.read()
                    Task { @MainActor in completion(.success(value)) }
                },
                save: { text, source, completion in
                    let version = draft.saveText(text, source: source)
                    Task { @MainActor in completion(.success(version)) }
                },
                send: { text, _, _ in try await fixture.sendText(text) },
                loadQuotes: { draft.readQuotes() },
                saveQuotes: { quotes, completion in
                    let version = draft.saveQuotes(quotes)
                    Task { @MainActor in completion(.success(version)) }
                },
                sendQuotes: { quotes in
                    let text = quotes.tabs.map { $0.answer }.filter { !$0.isEmpty }.joined(separator: "\n\n")
                    return try await fixture.sendText(text)
                }
            ) : nil
            var subscription = WorkspaceHistorySubscription(
                next: {
                    var iterator = fixture.feed.stream.makeAsyncIterator()
                    return await iterator.next()
                },
                close: { fixture.feed.continuation.finish() },
                loadOlder: { await fixture.loadOlder() },
                retry: { await fixture.start(failed: false) },
                sendText: { try await fixture.sendText($0) },
                textDraft: textDraft,
                openQuoteSource: openQuote,
                reactionParticipantName: { id in
                    ["fixture-peer-a": "Alex Morgan", "fixture-peer-b": "Taylor Chen"][id]
                },
                toggleReaction: { try await fixture.toggleReaction(id: $0, emojiID: $1) },
                startAttachmentUpload: startUpload,
                receivedAttachmentPreview: (receivedAttachments || bubbles) ? .init(acquire: { target in
                    try await fixture.preview(target)
                }) : nil,
                editText: { try await fixture.editText(id: $0, expectedBody: $1, expectedUpdatedAt: $2, text: $3) },
                mentionPeople: {
                    guard bubbles else { return [] }
                    return [
                        WorkspaceMentionPerson(id: "11111111-1111-4111-8111-111111111111", name: "Alex Morgan", email: nil),
                        WorkspaceMentionPerson(id: "22222222-2222-4222-8222-222222222222", name: "Анна Волкова", email: nil)
                    ]
                },
                deleteMessage: { try await fixture.deleteMessage(id: $0) }
            )
            if ProcessInfo.processInfo.arguments.contains("--history-fixture-call-cards") {
                subscription.workspaceCallEnded = { id, _ in id.hasSuffix("2") }
            }
            if bubbles {
                subscription.confirmFirstUnread = { token in await fixture.finishPosition(token, cancel: false) }
                subscription.cancelFirstUnread = { token in await fixture.finishPosition(token, cancel: true) }
                subscription.forward = WorkspaceForwardSource(
                    load: {
                        [MobileForwardChat(id: "fixture-destination", title: "Fixture recipient", direct: true, email: nil, topics: [])]
                    },
                    send: { ids, chat, topic in try await fixture.forward(ids, chat: chat, topic: topic) },
                    sendFragment: { id, fragment, chat, topic in
                        try await fixture.forwardFragment(id, fragment: fragment, chat: chat, topic: topic)
                    }
                )
                subscription.openQuotePosition = { id, quoted in try await fixture.quotePosition(id, quoted: quoted) }
            }
            return subscription
        }
    }
}

/// Хранит синтетический черновик фикстуры между действиями редактора.
private final class FixtureQuoteDraftStore: @unchecked Sendable {
    private let lock = NSLock()
    private var version: UInt64 = 0
    private var text: MobileTextDraft?
    private var quotes: MobileQuoteDraft?

    /// Возвращает текущий текст фикстуры.
    func read() -> MobileTextDraft? { lock.withLock { text } }

    /// Возвращает вкладки фикстуры.
    func readQuotes() -> MobileQuoteDraft? { lock.withLock { quotes } }

    /// Сохраняет обычный ввод.
    func saveText(_ markdown: String, source: String?) -> MobileTextDraftVersion {
        lock.withLock {
            version += 1
            let current = MobileTextDraftVersion(id: "fixture-draft", version: version)
            text = MobileTextDraft(markdown: markdown, version: current, replySource: source)
            quotes = nil
            return current
        }
    }

    /// Сохраняет вкладки в памяти фикстуры.
    func saveQuotes(_ value: MobileQuoteDraft) -> MobileTextDraftVersion {
        lock.withLock {
            version += 1
            let current = MobileTextDraftVersion(id: "fixture-draft", version: version)
            quotes = value
            text = MobileTextDraft(markdown: "", version: current, replySource: nil)
            return current
        }
    }
}

/// Имитирует загрузку обычного вложения.
private enum HistoryFixtureUpload {
    static func start(_ staged: WorkspaceStagedAttachment, destination: HistoryFixtureFeed) -> WorkspaceAttachmentUpload {
        let byteCount = staged.byteCount
        let stream = AsyncStream<WorkspaceAttachmentUploadUpdate>.makeStream()
        let worker = Task {
            defer { stream.continuation.finish() }
            for step in 0..<4 {
                do { try await Task.sleep(for: .milliseconds(300)) } catch { return }
                stream.continuation.yield(.uploading(loadedBytes: byteCount * UInt64(step) / 4, totalBytes: byteCount))
            }
            stream.continuation.yield(.ready)
        }
        var upload = WorkspaceAttachmentUpload(
            next: {
                var iterator = stream.stream.makeAsyncIterator()
                return await iterator.next()
            },
            cancel: {
                worker.cancel()
                stream.continuation.finish()
            },
            send: { markdown in
                try await destination.sendAttachments([staged], markdown: markdown)
            }
        )
        upload.sendDraft = { markdown, _, _ in
            try await destination.sendAttachments([staged], markdown: markdown)
        }
        upload.sendFixtureGroup = { drafts, markdown in
            try await destination.sendAttachments(drafts, markdown: markdown)
        }
        return upload
    }
}

/// Посылает полное окно в том же порядке, что и ядро.
private actor HistoryFixtureFeed {
    let feed = AsyncStream<WorkspaceHistorySnapshot>.makeStream()
    private static let video = WorkspaceReceivedAttachment(id: "fixture-received-video", displayName: "fixture-video.mov", kind: .video, contentType: "video/quicktime")
    private let filesDirectory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private var sentFiles: [String: URL] = [:]
    private var storedBytes: UInt64 = 0

    deinit { try? FileManager.default.removeItem(at: filesDirectory) }

    private static let attachment = WorkspaceReceivedAttachment(id: "fixture-received-file", displayName: "Project brief.txt")
    private let route: WorkspaceHistoryRoute
    private let receivedAttachments: Bool
    private let bubbles: Bool
    private let delayedPages: Bool
    private var firstNumber: Int
    private var loadingOlder = false
    private var hasOlderPage: Bool { firstNumber > 1 }
    private var position: WorkspaceFirstUnreadPosition?
    private var previousFirstNumber = 1
    private var status: WorkspaceHistorySnapshot.Status = .loading
    private var outgoing: [WorkspaceHistoryRow] = []
    private var changedRows: [String: WorkspaceHistoryRow] = [:]
    private var deletedIDs: Set<String> = []
    private var visibleRows: [WorkspaceHistoryRow] = []

    init(route: WorkspaceHistoryRoute, receivedAttachments: Bool, bubbles: Bool, delayedPages: Bool) {
        self.route = route
        self.receivedAttachments = receivedAttachments
        self.bubbles = bubbles
        self.delayedPages = delayedPages
        self.firstNumber = delayedPages ? 61 : 21
    }

    /// Отдаёт временную копию только для ссылки из текущего снимка фикстуры.
    func preview(_ target: WorkspaceReceivedAttachmentTarget) throws -> WorkspaceReceivedAttachmentLease {
        guard target.route == route, status == .ready,
              let row = visibleRows.first(where: { $0.id == target.messageID }),
              let attachment = row.receivedAttachments.first(where: { $0.id == target.referenceID }) else {
            throw WorkspaceMessageActionFailure.unavailable
        }

        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let url = directory.appendingPathComponent(attachment.displayName)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        do {
            let bytes: Data
            if let stored = sentFiles[attachment.id] {
                bytes = try Data(contentsOf: stored)
            } else if attachment.kind == .image {
                // Цветной кадр создаётся локально и живёт только до освобождения lease.
                let renderer = UIGraphicsImageRenderer(size: CGSize(width: 240, height: 160))
                bytes = renderer.image { context in
                    UIColor.systemOrange.setFill()
                    context.fill(CGRect(x: 0, y: 0, width: 240, height: 160))
                    UIColor.systemBlue.setFill()
                    context.fill(CGRect(x: 0, y: 100, width: 240, height: 60))
                }.pngData() ?? Data()
            } else if attachment.id == Self.video.id {
                // Проверочная сборка читает видео, которое тест положил во временный каталог.
                let source = FileManager.default.temporaryDirectory.appendingPathComponent("fixture-video.mov")
                bytes = try Data(contentsOf: source)
            } else {
                bytes = Data("Synthetic attachment preview.".utf8)
            }
            try bytes.write(to: url, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o400], ofItemAtPath: url.path)
        } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
        return .init(fileURL: url, release: { try? FileManager.default.removeItem(at: directory) })
    }

    /// Показывает ошибку или последнюю страницу чата.
    func start(failed: Bool) {
        publish(status: failed ? .failed : .ready)
    }

    /// Добавляет ранние сообщения в начало окна.
    func loadOlder() async {
        guard hasOlderPage, !loadingOlder else { return }
        loadingOlder = true
        if delayedPages {
            publish(status: .ready)
            try? await Task.sleep(for: .seconds(1))
        }
        firstNumber = max(1, firstNumber - 20)
        loadingOlder = false
        publish(status: .ready)
    }

    /// Сохраняет выбранные файлы до удаления черновика и публикует карточки сообщения.
    func sendAttachments(_ drafts: [WorkspaceStagedAttachment], markdown: String) throws -> String {
        guard status == .ready, !drafts.isEmpty, drafts.count <= 20 else {
            throw WorkspaceTextComposerFailure.unavailable
        }
        let limit: UInt64 = 100 * 1024 * 1024
        var total = storedBytes
        for draft in drafts {
            guard draft.byteCount <= limit - total else { throw WorkspaceTextComposerFailure.unavailable }
            total += draft.byteCount
        }
        try FileManager.default.createDirectory(at: filesDirectory, withIntermediateDirectories: true)
        var copies: [String: URL] = [:]
        var cards: [WorkspaceReceivedAttachment] = []
        do {
            for draft in drafts {
                let id = UUID().uuidString
                let url = filesDirectory.appendingPathComponent(id)
                try FileManager.default.copyItem(at: draft.fileURL, to: url)
                copies[id] = url
                let type = UTType(mimeType: draft.contentType)
                let kind: MobileReceivedAttachmentKind = type?.conforms(to: .image) == true ? .image :
                    type?.conforms(to: .movie) == true ? .video : type?.conforms(to: .audio) == true ? .audio : .file
                cards.append(.init(id: id, displayName: draft.filename, kind: kind,
                                   contentType: draft.contentType, declaredSizeBytes: draft.byteCount))
            }
        } catch {
            for url in copies.values { try? FileManager.default.removeItem(at: url) }
            throw error
        }
        sentFiles.merge(copies) { _, new in new }
        storedBytes = total
        let id = UUID().uuidString
        outgoing.append(.init(id: id, body: markdown, sentAt: nil, direction: .outgoing,
                              delivery: .waiting, receivedAttachments: cards))
        publish(status: .ready)
        Task {
            try? await Task.sleep(for: .seconds(1))
            updateDelivery(id, to: .sending)
            try? await Task.sleep(for: .seconds(1))
            updateDelivery(id, to: .confirmed)
        }
        return id
    }

    /// Имитирует приём в очередь и доставку под тем же UUID внутри локальной фикстуры.
    func sendText(_ markdown: String) throws -> String {
        guard status == .ready else { throw WorkspaceTextComposerFailure.unavailable }
        let id = UUID().uuidString
        outgoing.append(.init(
            id: id, body: markdown, sentAt: nil, direction: .outgoing, delivery: .waiting
        ))
        publish(status: .ready)
        Task {
            try? await Task.sleep(for: .seconds(1))
            updateDelivery(id, to: .sending)
            try? await Task.sleep(for: .seconds(1))
            updateDelivery(id, to: .confirmed)
        }
        return id
    }

    private func updateDelivery(_ id: String, to delivery: WorkspaceHistoryRow.Delivery) {
        guard let index = outgoing.firstIndex(where: { $0.id == id }) else { return }
        let row = outgoing[index]
        outgoing[index] = .init(
            id: row.id,
            body: row.body,
            sentAt: delivery == .confirmed ? Date() : nil,
            direction: row.direction,
            delivery: delivery,
            editable: delivery == .confirmed && row.receivedAttachments.isEmpty,
            deletable: delivery == .confirmed,
            receivedAttachments: row.receivedAttachments
        )
        publish(status: status)
    }

    /// Записывает одну синтетическую отправку только для строк текущего окна.
    func forward(_ ids: [String], chat: String, topic: String?) throws {
        guard bubbles, status == .ready, chat == "fixture-destination", topic == nil,
              !ids.isEmpty, Set(ids).count == ids.count,
              ids.allSatisfy({ id in visibleRows.contains { $0.id == id && $0.forwardable } }) else {
            throw WorkspaceMessageActionFailure.unavailable
        }
        outgoing.append(.init(id: UUID().uuidString, body: "Forwarded \(ids.count) messages: \(ids.joined(separator: ", "))",
                              sentAt: Date(), direction: .outgoing, delivery: .confirmed))
        publish(status: status)
    }

    /// Показывает только выделенный текст разрешённой синтетической строки.
    func forwardFragment(_ id: String, fragment: String, chat: String, topic: String?) throws {
        guard bubbles, status == .ready, chat == "fixture-destination", topic == nil,
              let row = visibleRows.first(where: { $0.id == id && $0.forwardable }),
              !fragment.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              row.body.contains(fragment) else { throw WorkspaceMessageActionFailure.unavailable }
        outgoing.append(.init(id: UUID().uuidString, body: fragment, sentAt: Date(),
                              direction: .outgoing, delivery: .confirmed))
        publish(status: status)
    }

    /// Открывает старую страницу только для известной цитаты.
    func quotePosition(_ id: String, quoted: String) throws -> String? {
        guard bubbles, status == .ready, position == nil,
              id == "fixture-message-5", quoted == "bubble-quote-older",
              visibleRows.contains(where: { $0.id == quoted }) else {
            throw WorkspaceMessageActionFailure.unavailable
        }
        previousFirstNumber = firstNumber
        firstNumber = 1
        position = .init(token: 1, messageID: id)
        publish(status: status)
        return id
    }

    /// Подтверждает переход или возвращает прежнее окно.
    func finishPosition(_ token: UInt64, cancel: Bool) {
        guard position?.token == token else { return }
        if cancel { firstNumber = previousFirstNumber }
        position = nil
        publish(status: status)
    }

    /// Открывает только известную ссылку внутри синтетической истории.
    func openQuote(_ id: String, quotedID: String?) throws -> WorkspaceHistoryRow {
        if bubbles, status == .ready, id == "fixture-message-5", quotedID == "bubble-quote-older",
           visibleRows.contains(where: { $0.id == "bubble-quote-older" }) {
            return .init(id: id, body: "Example message 5", sentAt: nil, direction: .outgoing, delivery: .confirmed, replyTopic: "fixture-topic")
        }
        guard bubbles, status == .ready, id == "fixture-message-40", quotedID == "bubble-quote",
              visibleRows.contains(where: { $0.id == "bubble-quote" }),
              let row = visibleRows.first(where: { $0.id == id }) else {
            throw WorkspaceMessageActionFailure.unavailable
        }
        return row
    }

    /// Меняет реакцию в синтетическом снимке для проверки обоих направлений.
    func toggleReaction(id: String, emojiID: String) throws {
        guard status == .ready, var row = visibleRows.first(where: { $0.id == id }),
              row.delivery == .confirmed else { throw WorkspaceMessageActionFailure.unavailable }
        let current = row.reactions.first { $0.id == emojiID }
        let isOwn = current?.isOwn == true
        let count = (current?.count ?? 0) + (isOwn ? -1 : 1)
        row.reactions.removeAll { $0.id == emojiID }
        if count > 0 {
            row.reactions.append(.init(emoji: .init(serverID: emojiID), count: count, isOwn: !isOwn))
        }
        changedRows[id] = row
        publish(status: status)
    }

    /// Правит одну синтетическую строку с проверкой исходного текста и версии.
    func editText(id: String, expectedBody: String, expectedUpdatedAt: String?, text: String) throws {
        guard status == .ready, let row = visibleRows.first(where: { $0.id == id }), row.editable else {
            throw WorkspaceMessageActionFailure.unavailable
        }
        guard row.body == expectedBody, row.updatedAt == expectedUpdatedAt else {
            throw WorkspaceMessageActionFailure.stale
        }
        changedRows[id] = .init(
            id: row.id, body: text, sentAt: row.sentAt, direction: row.direction, delivery: row.delivery,
            reactions: row.reactions, editable: true, deletable: row.deletable, updatedAt: UUID().uuidString
        )
        publish(status: status)
    }

    /// Убирает подтверждённую строку из синтетических снимков, включая следующую страницу.
    func deleteMessage(id: String) throws {
        guard status == .ready, visibleRows.contains(where: { $0.id == id && $0.deletable }) else {
            throw WorkspaceMessageActionFailure.unavailable
        }
        deletedIDs.insert(id)
        publish(status: status)
    }

    /// Отдельный набор для визуальной проверки не меняет прежний сценарий истории.
    private static var bubbleSamples: [WorkspaceHistoryRow] {
        let date = Date(timeIntervalSince1970: 1_767_267_000)
        let quote = WorkspaceQuoteHeader(sourceID: "fixture-message-40", author: "Alex Morgan", fragment: "The build is ready for review.", answer: "Thanks, I will check it.")
        let photo = WorkspaceReceivedAttachment(id: "fixture-photo", displayName: "Landscape.png", kind: .image, contentType: "image/png")
        var result: [WorkspaceHistoryRow] = [
            .init(id: "bubble-short", body: "Hello!", sentAt: date, direction: .incoming, authorID: "fixture-peer-a", delivery: .confirmed,
                  reactions: [
                      .init(emoji: .init(serverID: "heart"), count: 2, isOwn: true, users: ["fixture-peer-a", "fixture-peer-b"]),
                      .init(emoji: .init(serverID: "thumbs_up"), count: 4, isOwn: false)
                  ]),
            .init(id: "bubble-long", body: "A longer message can wrap over several lines while keeping its time visible and the width stable when the menu opens.", sentAt: date, direction: .outgoing, authorID: "fixture-self", delivery: .confirmed),
            .init(id: "bubble-quote", body: "Thanks, I will check it.", sentAt: date, direction: .outgoing, authorID: "fixture-self", delivery: .confirmed, replyTopic: "fixture-topic", quote: quote),
            .init(id: "bubble-quote-older", body: "An earlier note.", sentAt: date, direction: .outgoing, authorID: "fixture-self", delivery: .confirmed, replyTopic: "fixture-topic",
                  quote: .init(sourceID: "fixture-message-5", author: "Alex Morgan", fragment: "Example message 5", answer: "An earlier note.")),
            .init(id: "bubble-multi", body: "Multiple quotes", sentAt: date, direction: .incoming, authorID: "fixture-peer-a", delivery: .confirmed,
                  quoteBlocks: [.text("First:"), .quote(sourceID: "first", author: "Alex Morgan", fragment: "A saved fragment"), .text("And another:"), .quote(sourceID: "second", author: "Taylor Chen", fragment: "Another saved fragment"), .text("A document is attached.")],
                  receivedAttachments: [attachment]),
            .init(id: "bubble-forward", body: "Forwarded message", sentAt: date, direction: .incoming, authorID: "fixture-peer-b", delivery: .confirmed,
                  forwardCard: .init(author: "Alex Morgan", text: "A forwarded message.")),
            .init(id: "bubble-files", body: "Files", sentAt: date, direction: .incoming, authorID: "fixture-peer-b", delivery: .confirmed,
                  receivedAttachments: [photo, attachment])
        ]
        for (index, delivery) in [WorkspaceHistoryRow.Delivery.waiting, .sending, .unknown, .blocked, .rejected].enumerated() {
            result.append(.init(id: "bubble-delivery-\(index)", body: "Delivery status", sentAt: date, direction: .outgoing, delivery: delivery))
        }
        return result
    }

    /// Идентификаторы строк второй страницы совпадают при повторной публикации.
    private func publish(status: WorkspaceHistorySnapshot.Status) {
        self.status = status
        let populatedRoute = switch route.conversation {
        case let .direct(chatID), let .directMention(chatID, _): chatID.rawValue == "fixture-1"
        case .topic: true
        }
        let hasMessages = populatedRoute && status == .ready
        let rows: [WorkspaceHistoryRow] = hasMessages ? (firstNumber...(delayedPages ? 80 : 40)).map { number in
            let body = switch number {
            case 39: "I’ll send the review notes here."
            case 40: "The build is ready for review."
            default: "Example message \(number)"
            }
            return WorkspaceHistoryRow(
                id: "fixture-message-\(number)",
                body: body,
                sentAt: Date(timeIntervalSince1970: 1_767_264_000 + Double(number * 60)),
                direction: number.isMultiple(of: 2) ? .incoming : .outgoing,
                delivery: .confirmed,
                reactions: number == 40 ? [.init(emoji: .init(serverID: "thumbs_up"), count: 2, isOwn: false)] : [],
                editable: !number.isMultiple(of: 2),
                deletable: !number.isMultiple(of: 2),
                replyTopic: bubbles ? "fixture-topic" : nil,
                receivedAttachments: number == 40 && receivedAttachments ? [Self.attachment] : []
            )
        } : []
        let callCards: [WorkspaceHistoryRow] = hasMessages && ProcessInfo.processInfo.arguments.contains("--history-fixture-call-cards")
            ? (1...2).map { number in
                .init(id: "fixture-call-\(number)",
                      callID: "00000000-0000-4000-8000-00000000000\(number)",
                      callTopicID: "00000000-0000-4000-8000-000000000003",
                      body: "", sentAt: Date(timeIntervalSince1970: 1_767_267_100 + Double(number * 60)),
                      direction: number == 1 ? .outgoing : .incoming, delivery: .confirmed)
            } : []
        let samples = hasMessages && bubbles ? Self.bubbleSamples : []
        let videoRows: [WorkspaceHistoryRow] = hasMessages && ProcessInfo.processInfo.arguments.contains("--history-fixture-received-video")
            ? [.init(id: "fixture-video-message", body: "Video", sentAt: Date(timeIntervalSince1970: 1_767_267_100), direction: .incoming, authorID: "fixture-peer-a", delivery: .confirmed, receivedAttachments: [Self.video])]
            : []
        let displayedRows = ProcessInfo.processInfo.arguments.contains("--history-fixture-call-cards")
            ? callCards : rows + samples + videoRows + outgoing
        visibleRows = displayedRows.filter { !deletedIDs.contains($0.id) }.map { row in
            var result = changedRows[row.id] ?? row
            if bubbles && ["bubble-short", "bubble-long", "fixture-message-39"].contains(row.id) {
                result.forwardable = true
            }
            return result
        }
        feed.continuation.yield(.init(
            route: route,
            status: status,
            older: hasMessages && hasOlderPage ? (loadingOlder ? .loading : .available) : .end,
            composer: status == .ready ? .ready : .checking,
            rows: visibleRows,
            olderRevision: UInt64(firstNumber),
            replyTopic: bubbles ? "fixture-topic" : nil,
            firstUnreadPosition: position
        ))
    }
}
#endif
