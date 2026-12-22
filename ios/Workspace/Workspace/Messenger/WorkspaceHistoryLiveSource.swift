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
            case let .directMention(chatID, expectedTopicID):
                try auth.openDirectMentionHistory(owner: owner, generation: route.scopeID.generation, chatId: chatID.rawValue, expectedTopicId: expectedTopicID.uuidString)
            case let .topic(streamID, topicID):
                try auth.openTopicHistory(
                    owner: owner,
                    generation: route.scopeID.generation,
                    streamId: streamID.uuidString,
                    topicId: topicID.uuidString
                )
            }
            let draftIO = WorkspaceTextDraftIO(history: history)
            return WorkspaceHistorySubscription(
                next: { await history.next().flatMap { WorkspaceHistorySnapshot(mobile: $0, expectedRoute: route) } },
                close: { draftIO.close() },
                loadOlder: { try history.loadOlder() },
                retry: { try history.retry() },
                sendText: { markdown in
                    do {
                        return try await history.sendText(markdown: markdown)
                    } catch let error as MobileHistoryError {
                        throw WorkspaceTextComposerFailure(mobile: error)
                    }
                },
                stickerPage: { query, favorite, marker in
                    let page = try await history.stickerPage(query: query, favorite: favorite, marker: marker)
                    return WorkspaceStickerPage(rows: page.rows.map {
                        WorkspaceSticker(id: $0.id, title: $0.title, favorite: $0.favorite)
                    }, next: page.next)
                },
                stickerImage: { Data(try await history.stickerImage(id: $0)) },
                favoriteSticker: { try await history.favoriteSticker(id: $0, favorite: $1) },
                sendSticker: { _ = try await history.sendSticker(id: $0) },

                pollAvailable: { history.pollAvailable() },
                sendPoll: { question, options in
                    return try await history.sendPoll(question: question, options: options)
                },
                listWorkspaceCalls: { try await history.listWorkspaceCalls() },
                createWorkspaceCall: { try await history.createWorkspaceCall(id: $0) },
                workspaceCallEnded: { try await history.workspaceCallEnded(id: $0, topicId: $1) },
                joinWorkspaceCall: { try await history.joinWorkspaceCall(id: $0) },
                requestKey: { try await history.requestKey(messageId: $0) },
                keyCapabilities: {
                    let capabilities = try await history.keyRequestCapabilities(messageId: $0)
                    return (capabilities.canGrant, capabilities.canReject)
                },
                respondKey: { try await history.respondToKeyRequest(messageId: $0, grant: $1) },
                protectedChat: .init(
                    info: { try await history.protectedChatInfo() },
                    respond: { try await history.respondProtectedRequests(ids: $0, grant: $1) },
                    rotate: { try await history.rotateProtectedKey(expected: $0) },
                    remove: { try await history.removeProtectedKey(id: $0) },
                    requestCurrent: { try await history.requestCurrentProtectedKey() }
                ),
                textDraft: .init(
                    load: { draftIO.load($0) },
                    save: { draftIO.save($0, replySource: $1, $2) },
                    send: { markdown, version, replySource in
                        do {
                            return try await history.sendComposerDraft(markdown: markdown, draft: version, replySource: replySource)
                        } catch let error as MobileHistoryError {
                            throw WorkspaceTextComposerFailure(mobile: error)
                        }
                    },
                    loadQuotes: { try await draftIO.loadQuotes() },
                    saveQuotes: { draftIO.saveQuotes($0, $1) },
                    sendQuotes: { quotes in
                        do { return try await draftIO.sendQuotes(quotes) }
                        catch let error as MobileHistoryError { throw WorkspaceTextComposerFailure(mobile: error) }
                    }
                ),
                reportVisibleRows: { history.reportVisibleRows(messageIds: $0) },
                openFirstUnread: { try await history.openFirstUnread() },
                openMentionPosition: { try await history.openMentionPosition(messageId: $0) },
                confirmFirstUnread: { try await history.confirmFirstUnreadPosition(token: $0) },
                cancelFirstUnread: { try await history.cancelFirstUnreadPosition(token: $0) },
                forward: .init(
                    load: { try history.forwardChats() },
                    send: { try await history.forwardMessages(messageIds: $0, chatId: $1, topicId: $2) },
                    sendFragment: { try await history.forwardFragment(messageId: $0, fragment: $1, chatId: $2, topicId: $3) }
                ),
                openQuoteSource: { id, quotedID in
                    .init(mobile: try await history.openQuoteSource(sourceId: id, quotedId: quotedID))
                },
                openQuotePosition: { try await history.openQuotePosition(sourceId: $0, quotedId: $1) },
                reactionParticipantName: { await history.reactionParticipantName(userId: $0) },
                setStar: { id, value in
                    do { try await history.setStar(messageId: id, starred: value) }
                    catch let error as MobileHistoryError { throw WorkspaceMessageActionFailure(mobile: error) }
                },
                pollVoters: { id, question, option, marker in
                    let page = try await history.pollVoters(messageId: id, question: question, option: option, marker: marker)
                    return (page.ids, page.next)
                },
                votePoll: { id, question, option, selected in
                    try await history.votePoll(messageId: id, question: question, option: option, selected: selected)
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
                            contentType: staged.contentType, byteCount: staged.byteCount,
                            dimensions: staged.dimensions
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
                        },
                        sendDraft: { markdown, version, replySource in
                            do {
                                return try await history.sendAttachmentDraft(
                                    upload: upload, markdown: markdown, draft: version, replySource: replySource
                                )
                            } catch let error as MobileHistoryError {
                                throw WorkspaceTextComposerFailure(mobile: error)
                            }
                        },
                        mobile: upload,
                        sendGroup: { uploads, markdown, version, replySource in
                            do {
                                return try await history.sendAttachmentsDraft(uploads: uploads, markdown: markdown, draft: version, replySource: replySource)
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
                        discardFile: { lease.discardFile() },
                        release: { lease.close() }
                    )
                }),
                files: .init(
                    list: { try await history.listFiles(reset: $0) },
                    preview: .init(acquire: { target in
                        guard target.route == route else { throw WorkspaceMessageActionFailure.unavailable }
                        let lease = try await history.openGalleryFile(messageId: target.messageID, fileId: target.referenceID)
                        guard let path = lease.filePath(), path.hasPrefix("/") else {
                            lease.close()
                            throw WorkspaceMessageActionFailure.unavailable
                        }
                        return .init(fileURL: URL(fileURLWithPath: path, isDirectory: false),
                                     waitForRevocation: { await lease.waitForRevocation() },
                                     release: { lease.close() })
                    })
                ),
                editText: { id, body, updatedAt, markdown in
                    do {
                        try await history.editText(
                            messageId: id, expectedBody: body, expectedUpdatedAt: updatedAt, markdown: markdown
                        )
                    } catch let error as MobileHistoryError {
                        throw WorkspaceMessageActionFailure(mobile: error)
                    }
                },
                copyLink: { id in
                    try await history.copyLink(messageId: id)
                },
                mentionPeople: {
                    let peers: [MobileDirectChatPeer]
                    switch route.conversation {
                    case let .topic(streamID, _):
                        peers = try await auth.mobileMentionChannelPeople(owner: owner, generation: route.scopeID.generation, channelId: streamID.uuidString)
                    case .direct, .directMention:
                        peers = try await auth.loadDirectChatPeers(owner: owner, generation: route.scopeID.generation)
                    }
                    return peers.map { WorkspaceMentionPerson(id: $0.id, name: $0.displayName, email: $0.email) }
                },
                deleteMessage: { id in
                    do {
                        try await history.deleteMessage(messageId: id)
                    } catch let error as MobileHistoryError {
                        throw switch error {
                        case .ActionUnconfirmed: WorkspaceMessageActionFailure.deleteUnconfirmed
                        case .DeleteForbidden: WorkspaceMessageActionFailure.deleteForbidden
                        case .ActionBusy, .ActionFailed: WorkspaceMessageActionFailure.deleteFailed
                        default: WorkspaceMessageActionFailure.unavailable
                        }
                    }
                }
            )
        }
    }
}

extension WorkspaceHistorySnapshot {
    /// Берёт адрес из ответа ядра, чтобы модель могла проверить его перед отрисовкой.
    init?(mobile: MobileHistorySnapshot, expectedRoute: WorkspaceHistoryRoute) {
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
            let chatID = WorkspaceChatListRow.ID(rawValue: mobile.chatId)
            if scopeID == expectedRoute.scopeID,
               case let .directMention(expectedChatID, _) = expectedRoute.conversation,
               chatID == expectedChatID {
                route = expectedRoute
            } else {
                route = .init(scopeID: scopeID, chatID: chatID)
            }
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
        case .encryptedReady: .encryptedReady
        case .encryptedLocked: .encryptedLocked
        }
        protectedChat = mobile.protectedChat == true
        olderRevision = mobile.olderRevision
        firstUnreadPosition = mobile.firstUnreadPosition.map { .init(token: $0.token, messageID: $0.messageId) }
        replyTopic = mobile.replyTopic
        quickReactions = mobile.quickReactions.map { WorkspaceMessageReactionEmoji(serverID: $0) }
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
        let protection: Protection = switch mobile.protection {
        case .plain: .plain
        case .locked: .locked
        case .decrypted: .decrypted
        case .keyRequest: .keyRequest
        case .keyRequested: .keyRequested
        case .keyGranted: .keyGranted
        case .keyRejected: .keyRejected
        case .keyAnnounced: .keyAnnounced
        }
        self.init(
            id: mobile.id,
            callID: mobile.callId,
            callTopicID: mobile.callTopicId,
            body: mobile.body,
            sentAt: workspaceMessengerDate(mobile.sentAt),
            direction: mobile.direction == .outgoing ? .outgoing : .incoming,
            protection: protection,
            protectionKeyID: mobile.protectionKeyId,
            protectionTopicID: mobile.protectionTopicId,
            keyRequestID: mobile.keyRequestId,
            authorID: mobile.forwardAuthor,
            delivery: delivery,
            reactions: mobile.reactions.map {
                .init(emoji: .init(serverID: $0.emoji), count: Int(clamping: $0.count), isOwn: $0.isOwn, users: $0.users)
            },
            starred: mobile.starred,
            unread: mobile.unread,
            editable: mobile.editable,
            deletable: mobile.deletable,
            copyLink: mobile.copyLink,
            forwardable: mobile.forwardTopic != nil,
            forwardCard: mobile.forwardCard,
            updatedAt: mobile.updatedAt,
            replyTopic: mobile.replyTopic,
            renderBody: mobile.renderBody,
            quote: mobile.quote.map { .init(sourceID: $0.sourceId, author: $0.author, fragment: $0.fragment, answer: $0.answer) },
            quoteBlocks: mobile.quoteBlocks?.compactMap { block in
                if let text = block.text { return .text(text) }
                if let quote = block.quote {
                    return .quote(sourceID: quote.sourceId, author: quote.author, fragment: quote.fragment)
                }
                return nil
            },
            receivedAttachments: mobile.receivedAttachments.map {
                .init(id: $0.id, displayName: $0.displayName, kind: $0.kind, contentType: $0.contentType, declaredSizeBytes: $0.sizeBytes)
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
             .WorkerUnavailable, .Closed, .InvalidMessage, .OpenQuoteCodeFence, .ComposerUnavailable,
             .MessageUnavailable, .EditUnavailable, .DeleteForbidden, .DraftDestinationChanged,
             .CallEnded: .unavailable
        }
    }
}

private extension WorkspaceTextComposerFailure {
    /// Переводит ошибки постановки текста или файла в очередь в подсказки редактора.
    init(mobile: MobileHistoryError) {
        self = switch mobile {
        case .InvalidMessage: .invalidMessage
        case .OpenQuoteCodeFence: .openQuoteCodeFence
        case .MessageUnavailable: .quoteUnavailable
        case .DraftDestinationChanged: .draftDestinationChanged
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
