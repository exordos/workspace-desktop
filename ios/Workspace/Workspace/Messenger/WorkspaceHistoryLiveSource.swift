import Foundation

extension WorkspaceHistorySource {
    /// Открывает историю через тот же профиль, который подтвердил текущий проект.
    static func live(auth: MobileAuth, owner: OwnerContext, route: WorkspaceHistoryRoute) -> Self {
        Self(attachmentPolicy: .init(maxBytes: mobileAttachmentMaxBytes())) {
            let history = switch route.conversation {
            case let .direct(chatID):
                try auth.openDirectHistory(
                    owner: owner,
                    generation: route.scopeID.generation,
                    chatId: chatID.rawValue
                )
            case let .topic(streamID, topicID):
                try auth.openTopicHistory(
                    owner: owner,
                    generation: route.scopeID.generation,
                    streamId: streamID.uuidString,
                    topicId: topicID.uuidString
                )
            }
            return WorkspaceHistorySubscription(
                next: { await history.next().flatMap(WorkspaceHistorySnapshot.init(mobile:)) },
                close: { history.close() },
                loadOlder: { try history.loadOlder() },
                retry: { try history.retry() },
                sendText: { markdown in
                    do {
                        return try await history.sendText(markdown: markdown)
                    } catch let error as MobileHistoryError {
                        throw WorkspaceTextComposerFailure(mobile: error)
                    }
                },
                toggleReaction: { id, emoji in
                    do {
                        _ = try await history.toggleReaction(messageId: id, emoji: emoji)
                    } catch let error as MobileHistoryError {
                        throw WorkspaceMessageActionFailure(mobile: error)
                    }
                },
                startAttachmentUpload: { staged in
                    let upload: MobileAttachmentUpload
                    do {
                        upload = try history.startAttachmentUpload(
                            filePath: staged.fileURL.path, filename: staged.filename,
                            contentType: staged.contentType, byteCount: staged.byteCount
                        )
                    } catch let error as MobileAttachmentError {
                        throw WorkspaceAttachmentDraftFailure(mobile: error)
                    }
                    return .init(
                        next: {
                            guard let update = await upload.next() else { return nil }
                            return switch update.status {
                            case .uploading: .uploading(loadedBytes: update.loadedBytes, totalBytes: update.totalBytes)
                            case .ready: .ready
                            case .failed: .failed(update.failure.map(WorkspaceAttachmentDraftFailure.init(mobile:)) ?? .uploadFailed)
                            case .canceled: .canceled
                            }
                        },
                        cancel: { upload.cancel() },
                        send: { markdown in
                            do {
                                return try await history.sendAttachment(upload: upload, markdown: markdown)
                            } catch let error as MobileHistoryError {
                                throw WorkspaceTextComposerFailure(mobile: error)
                            }
                        }
                    )
                },
                receivedAttachmentPreview: .init(acquire: { target in
                    guard target.route == route else { throw WorkspaceMessageActionFailure.unavailable }
                    let lease = try await history.openReceivedAttachment(
                        messageId: target.messageID, attachmentId: target.referenceID
                    )
                    guard let path = lease.filePath(), path.hasPrefix("/") else {
                        lease.close()
                        throw WorkspaceMessageActionFailure.unavailable
                    }
                    return .init(
                        fileURL: URL(fileURLWithPath: path, isDirectory: false),
                        waitForRevocation: { await lease.waitForRevocation() },
                        release: { lease.close() }
                    )
                }),
                editText: { id, body, updatedAt, markdown in
                    do {
                        try await history.editText(
                            messageId: id, expectedBody: body, expectedUpdatedAt: updatedAt, markdown: markdown
                        )
                    } catch let error as MobileHistoryError {
                        throw WorkspaceMessageActionFailure(mobile: error)
                    }
                }
            )
        }
    }
}

private extension WorkspaceHistorySnapshot {
    /// Берёт адрес из ответа ядра, чтобы модель могла проверить его перед отрисовкой.
    init?(mobile: MobileHistorySnapshot) {
        let scopeID = WorkspaceSignedInScope(
            context: mobile.owner,
            generation: mobile.generation,
            projectName: nil
        ).id
        if let topic = mobile.topicId {
            guard let streamID = UUID(uuidString: mobile.chatId),
                  let topicID = UUID(uuidString: topic) else { return nil }
            route = .init(scopeID: scopeID, streamID: streamID, topicID: topicID)
        } else {
            route = .init(scopeID: scopeID, chatID: .init(rawValue: mobile.chatId))
        }
        status = switch mobile.status {
        case .loading: .loading
        case .ready: .ready
        case .failed: .failed
        case .accessLost: .accessLost
        }
        older = switch mobile.older {
        case .available: .available
        case .loading: .loading
        case .end: .end
        }
        composer = switch mobile.composer {
        case .checking: .checking
        case .ready: .ready
        case .unavailable: .unavailable
        }
        rows = mobile.rows.map(WorkspaceHistoryRow.init(mobile:))
    }
}

private extension WorkspaceHistoryRow {
    /// Сохраняет текст и направление строки, разбирает серверное время для SwiftUI.
    init(mobile: MobileHistoryRow) {
        let delivery: Delivery = switch mobile.delivery {
        case .confirmed: .confirmed
        case .waiting: .waiting
        case .sending: .sending
        case .unknown: .unknown
        case .blocked: .blocked
        case .rejected: .rejected
        }
        self.init(
            id: mobile.id,
            body: mobile.body,
            sentAt: workspaceMessengerDate(mobile.sentAt),
            direction: mobile.direction == .outgoing ? .outgoing : .incoming,
            delivery: delivery,
            reactions: mobile.reactions.map {
                .init(emoji: .init(serverID: $0.emoji), count: Int(clamping: $0.count), isOwn: $0.isOwn)
            },
            editable: mobile.editable,
            updatedAt: mobile.updatedAt,
            receivedAttachments: mobile.receivedAttachments.map {
                .init(id: $0.id, displayName: $0.displayName)
            }
        )
    }
}


private extension WorkspaceMessageActionFailure {
    /// Переводит ошибки ABI в безопасные подсказки для экрана.
    init(mobile: MobileHistoryError) {
        self = switch mobile {
        case .StaleMessage: .stale
        case .ActionUnconfirmed: .unconfirmed
        case .ActionBusy, .ActionFailed, .QueueWriteFailed: .failed
        case .InvalidChat, .InvalidTopic, .ConversationUnavailable, .SessionUnavailable,
             .WorkerUnavailable, .Closed, .InvalidMessage, .ComposerUnavailable,
             .MessageUnavailable, .EditUnavailable: .unavailable
        }
    }
}

private extension WorkspaceTextComposerFailure {
    /// Переводит ошибки постановки текста или файла в очередь в подсказки редактора.
    init(mobile: MobileHistoryError) {
        self = switch mobile {
        case .InvalidMessage: .invalidMessage
        case .QueueWriteFailed: .queueWriteFailed
        default: .unavailable
        }
    }
}

private extension WorkspaceAttachmentDraftFailure {
    /// Показывает безопасную причину сбоя без пути к файлу и ответа сервера.
    init(mobile: MobileAttachmentError) {
        self = switch mobile {
        case .Empty: .empty
        case .TooLarge: .tooLarge
        case .InvalidFile: .unsupported
        case .Unreadable: .unreadable
        default: .uploadFailed
        }
    }
}
