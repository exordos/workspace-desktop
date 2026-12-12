import SwiftUI

/// Назначение системного стека мессенджера с отдельной историей для каждого маршрута.
struct WorkspaceHistoryScreen: View {
    let route: WorkspaceHistoryRoute
    let title: String
    let source: WorkspaceHistorySource

    var body: some View {
        WorkspaceHistoryContent(route: route, source: source)
            .id(route)
            .navigationTitle(Text(verbatim: title))
            .navigationBarTitleDisplayMode(.inline)
    }
}

/// Состояние экрана и его задачи живут, пока открыт выбранный чат.
private struct WorkspaceHistoryContent: View {
    @State private var model: WorkspaceHistoryModel

    /// Создаёт новое состояние при смене владельца, поколения или чата.
    init(route: WorkspaceHistoryRoute, source: WorkspaceHistorySource) {
        _model = State(initialValue: WorkspaceHistoryModel(route: route, source: source))
    }

    var body: some View {
        let attempt = model.attempt
        let command = model.command

        VStack(spacing: 0) {
            if model.rows.isEmpty && model.older == .end {
                if let status {
                    WorkspaceScreenStatus(state: status)
                        .frame(maxHeight: .infinity)
                }
            } else {
                if let status {
                    WorkspaceScreenStatus(state: status)
                }
                WorkspaceHistoryTimeline(
                    rows: model.rows,
                    older: model.older,
                    isRequestingOlder: command == .loadOlder,
                    canLoadOlder: model.status == .ready && command == nil,
                    loadOlder: model.loadOlder,
                    actions: model.actions(for:),
                    pendingActions: model.pendingActions,
                    perform: perform,
                    canOpenAttachment: model.receivedAttachmentPreview?.hasAccess == true,
                    openAttachment: model.openReceivedAttachment(_:in:)
                )
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if model.status != .accessLost {
                WorkspaceTextComposer(model: model.composer, sendText: model.sendText, history: model)
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .modifier(WorkspaceReceivedAttachmentPreviewPresentation(model: model.receivedAttachmentPreview))
        .task(id: attempt) { await model.observe(attempt: attempt) }
        .task(id: command) {
            if let command { await model.run(command) }
        }
    }

    /// Запускает действие для строки, которую выбрал пользователь.
    private func perform(_ request: WorkspaceMessageActions.Request) {
        Task { await model.perform(request) }
    }

    /// Сообщает о пустой истории только после загрузки всех доступных страниц.
    private var status: WorkspaceScreenStatus.State? {
        switch model.status {
        case .loading:
            .loading(title: String(localized: "Loading history"))
        case .ready:
            if model.rows.isEmpty && model.older == .end {
                .empty(title: String(localized: "No messages yet"), message: nil)
            } else {
                nil
            }
        case .failed:
            if model.command == .retry {
                .loading(title: String(localized: "Loading history"))
            } else {
                .error(
                    title: String(localized: "Couldn’t load history"),
                    message: nil,
                    retryTitle: String(localized: "Try again"),
                    retry: model.retry
                )
            }
        case .accessLost:
            .empty(title: String(localized: "Chat access was lost"), message: nil)
        }
    }
}

/// Нативная прокрутка отсчитывает смещение от новых сообщений.
private struct WorkspaceHistoryTimeline: View {
    let rows: [WorkspaceHistoryRow]
    let older: WorkspaceHistorySnapshot.Older
    let isRequestingOlder: Bool
    let canLoadOlder: Bool
    let loadOlder: () -> Void
    let actions: (WorkspaceHistoryRow) -> WorkspaceMessageActions?
    let pendingActions: Set<WorkspaceMessageActions.Request>
    let perform: (WorkspaceMessageActions.Request) -> Void
    let canOpenAttachment: Bool
    let openAttachment: (WorkspaceReceivedAttachment, WorkspaceHistoryRow) -> Void

    var body: some View {
        GeometryReader { geometry in
            ScrollView {
                // При догрузке старые строки добавляются за существующими.
                // Координаты строк с теми же UUID остаются прежними даже у края экрана.
                LazyVStack(spacing: WorkspaceMetrics.Chat.rowPadding) {
                    ForEach(Array(rows.enumerated().reversed()), id: \.element.id) { index, row in
                        WorkspaceHistoryBubble(
                            row: row,
                            maxWidth: geometry.size.width * 0.8,
                            actions: actions(row),
                            pendingActions: pendingActions,
                            perform: perform,
                            canOpenAttachment: canOpenAttachment,
                            openAttachment: openAttachment
                        )
                            .scaleEffect(x: 1, y: -1)
                            .accessibilitySortPriority(Double(rows.count - index))
                    }
                    if older != .end {
                        olderControl
                            .scaleEffect(x: 1, y: -1)
                            .accessibilitySortPriority(Double(rows.count + 1))
                    }
                }
                .padding(WorkspaceMetrics.Chat.horizontalInset)
                .frame(minHeight: geometry.size.height, alignment: .top)
                .accessibilityElement(children: .contain)
            }
            .modifier(WorkspaceHistoryScrollEdges())
            .scaleEffect(x: 1, y: -1)
            .clipped()
        }
    }

    /// Кнопка занимает место только пока ядро сообщает о ранних сообщениях.
    private var olderControl: some View {
        Group {
            if older == .loading || isRequestingOlder {
                ProgressView {
                    Text("Loading older messages")
                        .font(WorkspaceType.caption)
                }
            } else {
                Button(action: loadOlder) {
                    Text("Load older messages")
                        .font(WorkspaceType.label)
                }
                .disabled(!canLoadOlder)
            }
        }
        .tint(WorkspaceColors.accent)
        .frame(minHeight: WorkspaceMetrics.Auth.controlMinHeight)
    }
}

/// Убирает системное размытие, которое перекрывает перевёрнутую историю на iOS 26.
private struct WorkspaceHistoryScrollEdges: ViewModifier {
    func body(content: Content) -> some View {
        if #available(iOS 26.0, *) {
            content.scrollEdgeEffectHidden()
        } else {
            content
        }
    }
}

/// Пузырь сообщения использует общую типографику и цвета, которые учитывают тему.
private struct WorkspaceHistoryBubble: View {
    let row: WorkspaceHistoryRow
    let maxWidth: CGFloat
    let actions: WorkspaceMessageActions?
    let pendingActions: Set<WorkspaceMessageActions.Request>
    let perform: (WorkspaceMessageActions.Request) -> Void
    let canOpenAttachment: Bool
    let openAttachment: (WorkspaceReceivedAttachment, WorkspaceHistoryRow) -> Void

    private var outgoing: Bool { row.direction == .outgoing }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let actions, actions.allowsReactions || actions.editRequest != nil {
                bubble.contextMenu {
                    WorkspaceMessageActionsMenu(actions: actions, pending: pendingActions, perform: perform)
                }
            } else {
                bubble
            }
            if let actions, !actions.reactions.isEmpty {
                WorkspaceMessageReactionChips(actions: actions, pending: pendingActions, perform: perform)
            }
        }
        .frame(maxWidth: maxWidth, alignment: outgoing ? .trailing : .leading)
        .frame(maxWidth: .infinity, alignment: outgoing ? .trailing : .leading)
    }

    /// Оставляет текст и время одним элементом, а чипы доступны отдельно.
    private var bubble: some View {
        VStack(alignment: .leading, spacing: 0) {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline, spacing: WorkspaceMetrics.Chat.rowSpacing) {
                    message.fixedSize(horizontal: true, vertical: false)
                    metadata
                }
                VStack(alignment: .leading, spacing: 4) {
                    message.fixedSize(horizontal: false, vertical: true)
                    metadata.frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityValue(outgoing ? Text("Outgoing message") : Text("Incoming message"))
            ForEach(row.receivedAttachments) { attachment in
                WorkspaceReceivedAttachmentRow(attachment: attachment, enabled: canOpenAttachment) {
                    openAttachment(attachment, row)
                }
            }
        }
        .padding(WorkspaceMetrics.Chat.rowPadding)
        .background(
            outgoing ? WorkspaceColors.Chat.accent.opacity(0.18) : WorkspaceColors.Chat.rowFill,
            in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Chat.cornerRadius)
        )
    }

    /// Отображает переданный моделью текст напрямую.
    private var message: some View {
        Text(verbatim: row.body)
            .font(WorkspaceType.body)
            .foregroundStyle(WorkspaceColors.primaryText)
    }

    /// Показывает состояние исходящего сообщения, пока сервер не подтвердил его.
    private var metadata: some View {
        VStack(alignment: .trailing, spacing: 2) {
            time
            if let deliveryLabel {
                Text(deliveryLabel)
                    .font(WorkspaceType.caption)
                    .foregroundStyle(WorkspaceColors.Chat.secondaryText)
            }
        }
    }

    private var deliveryLabel: LocalizedStringKey? {
        switch row.delivery {
        case .confirmed: nil
        case .waiting: "Queued"
        case .sending: "Sending"
        case .unknown: "Checking delivery"
        case .blocked: "Sending blocked"
        case .rejected: "Message rejected"
        }
    }

    /// Показывает время в системной локали.
    @ViewBuilder
    private var time: some View {
        if let sentAt = row.sentAt {
            Text(sentAt, style: .time)
                .font(WorkspaceType.caption)
                .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                .fixedSize()
        }
    }
}
