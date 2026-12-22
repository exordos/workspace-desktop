import SwiftUI

/// Корень почты использует стек оболочки и меняет модель вместе с сеансом.
struct WorkspaceMailScreen: View {
    let scopeID: WorkspaceSignedInScope.ID
    let source: WorkspaceMailSource

    var body: some View {
        WorkspaceMailInboxScreen(scopeID: scopeID, source: source)
            .id(scopeID)
    }
}

/// Значение в пути не содержит адресов, темы, текста или ссылки ядра.
private struct WorkspaceMailRoute: Hashable {
    let id: String
}

private struct WorkspaceMailInboxScreen: View {
    @State private var model: WorkspaceMailModel

    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceMailSource) {
        _model = State(initialValue: WorkspaceMailModel(scopeID: scopeID, source: source))
    }

    var body: some View {
        let inboxAttempt = model.inboxAttempt
        let pageAttempt = model.pageAttempt
        Group {
            switch model.status {
            case .loading:
                status(.loading(title: workspaceLocalized("Loading mail")))
            case .unconfigured:
                status(.empty(
                    title: workspaceLocalized("Mail account isn’t set up"),
                    message: workspaceLocalized("Connect a mail account in Workspace to see your inbox.")
                ))
            case .denied:
                status(.empty(title: workspaceLocalized("Mail access is unavailable"), message: nil))
            case .failed:
                status(.error(
                    title: workspaceLocalized("Couldn’t load mail"),
                    message: nil,
                    retryTitle: workspaceLocalized("Try again"),
                    retry: model.retryInbox
                ))
            case .ready where model.rows.isEmpty && !model.hasMore:
                status(.empty(title: workspaceLocalized("Inbox is empty"), message: nil))
            case .ready:
                rows
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .workspaceNavigationTitle("Inbox")
        .navigationBarTitleDisplayMode(.inline)
        .navigationDestination(for: WorkspaceMailRoute.self) { route in
            if let row = model.rows.first(where: { $0.id == route.id }) {
                WorkspaceMailReader(row: row)
            } else {
                status(.empty(title: workspaceLocalized("Message unavailable"), message: nil))
            }
        }
        .task(id: inboxAttempt) { await model.loadInbox(attempt: inboxAttempt) }
        .task(id: pageAttempt) {
            if let pageAttempt { await model.loadNextPage(attempt: pageAttempt) }
        }
    }

    /// Отдельный заголовок даты не меняет порядок строк из ядра.
    private var rows: some View {
        let calendar = Calendar.current
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(Array(model.rows.enumerated()), id: \.element.id) { index, row in
                    let previous = index > 0 ? model.rows[index - 1].date : nil
                    if let day = row.date, previous.map({ !calendar.isDate($0, inSameDayAs: day) }) ?? true {
                        dayTitle(day, calendar: calendar)
                            .font(WorkspaceType.label)
                            .foregroundStyle(WorkspaceColors.secondaryText)
                            .accessibilityAddTraits(.isHeader)
                            .padding(.top, 12)
                            .padding(.bottom, 8)
                    }
                    NavigationLink(value: WorkspaceMailRoute(id: row.id)) {
                        WorkspaceMailRowView(row: row)
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("workspace.mail.message-row")
                    Divider()
                }
                paging
            }
            .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
        }
        .accessibilityIdentifier("workspace.mail.inbox")
    }

    /// В ближайших группах сохраняет подписи «Сегодня» и «Вчера» из макета.
    private func dayTitle(_ date: Date, calendar: Calendar) -> Text {
        if calendar.isDateInToday(date) { return Text("Today") }
        if calendar.isDateInYesterday(date) { return Text("Yesterday") }
        return Text(date, format: .dateTime.day().month().year())
    }

    @ViewBuilder
    private var paging: some View {
        switch model.paging {
        case .idle where model.hasMore:
            Button("Load more mail", action: model.requestNextPage)
                .frame(maxWidth: .infinity, minHeight: 44)
        case .loading:
            WorkspaceScreenStatus(state: .loading(title: workspaceLocalized("Loading more mail")))
        case .failed:
            WorkspaceScreenStatus(state: .error(
                title: workspaceLocalized("Couldn’t load more mail"),
                message: nil,
                retryTitle: workspaceLocalized("Try again"),
                retry: model.requestNextPage
            ))
        case .idle:
            EmptyView()
        }
    }

    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct WorkspaceMailRowView: View {
    let row: WorkspaceMailRow

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(spacing: 4) {
                Image(systemName: "person.crop.circle.fill")
                    .font(.title2)
                    .foregroundStyle(WorkspaceColors.secondaryText)
                if !row.isRead {
                    Circle()
                        .fill(WorkspaceColors.error)
                        .frame(width: 6, height: 6)
                }
            }
            .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: row.from)
                    .font(.subheadline.weight(row.isRead ? .regular : .semibold))
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .lineLimit(1)
                Text(verbatim: workspaceMailSubject(row.subject))
                    .font(WorkspaceType.body)
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .lineLimit(2)
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    if let preview = row.preview, !preview.isEmpty {
                        Text(verbatim: preview)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 0)
                    if let date = row.date {
                        Text(date, style: .time)
                            .fixedSize()
                    }
                }
                .font(WorkspaceType.caption)
                .foregroundStyle(WorkspaceColors.secondaryText)
            }
        }
        .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Chat.rowMinHeight, alignment: .leading)
        .padding(.vertical, 8)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityValue(row.isRead ? Text(verbatim: "") : Text("Unread"))
    }
}

private struct WorkspaceMailReader: View {
    let row: WorkspaceMailRow
    @State private var lifecycle = WorkspaceScreenLifecycle<String, WorkspaceMailDetail>()

    var body: some View {
        Group {
            switch lifecycle.phase {
            case .empty, .loading:
                status(.loading(title: workspaceLocalized("Loading message")))
            case let .ready(detail):
                content(detail)
            case let .error(error):
                status(failure(error))
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .workspaceNavigationTitle("Message")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            lifecycle.start(for: row.id) { try await row.loadDetail() }
        }
        .onDisappear {
            lifecycle.stop(for: row.id)
        }
    }

    /// Письмо и адреса отображаются как обычный текст, без обработки разметки.
    private func content(_ detail: WorkspaceMailDetail) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text(verbatim: workspaceMailSubject(detail.subject))
                    .font(.title3.weight(.semibold))
                    .accessibilityAddTraits(.isHeader)
                VStack(alignment: .leading, spacing: 4) {
                    Text(verbatim: detail.from)
                        .font(.headline)
                    if !detail.to.isEmpty {
                        Text("To: \(detail.to.formatted(.list(type: .and).locale(WorkspaceLocalization.shared.locale)))")
                    }
                    if !detail.cc.isEmpty {
                        Text("Cc: \(detail.cc.formatted(.list(type: .and).locale(WorkspaceLocalization.shared.locale)))")
                    }
                    if let date = detail.date {
                        Text(date, format: .dateTime.day().month().year().hour().minute())
                    }
                }
                .font(WorkspaceType.caption)
                .foregroundStyle(WorkspaceColors.secondaryText)
                .accessibilityElement(children: .combine)
                Divider()
                if let body = detail.body, !body.isEmpty {
                    Text(verbatim: body)
                        .font(.body)
                        .textSelection(.enabled)
                        .accessibilityIdentifier("workspace.mail.message-body")
                } else {
                    Text("No plain text available")
                        .font(WorkspaceType.body)
                        .foregroundStyle(WorkspaceColors.secondaryText)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(WorkspaceMetrics.Auth.horizontalInset)
        }
    }

    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// Повтор доступен при временном сбое чтения текущего письма.
    private func failure(_ error: any Error) -> WorkspaceScreenStatus.State {
        switch error as? WorkspaceMailSourceError {
        case .denied, .staleSession, .notFound:
            .empty(title: workspaceLocalized("Message unavailable"), message: nil)
        case .unavailable, nil:
            .error(
                title: workspaceLocalized("Couldn’t load message"),
                message: nil,
                retryTitle: workspaceLocalized("Try again"),
                retry: { lifecycle.retry(for: row.id) }
            )
        }
    }
}

private func workspaceMailSubject(_ subject: String?) -> String {
    guard let subject, !subject.isEmpty else { return workspaceLocalized("No subject") }
    return subject
}
