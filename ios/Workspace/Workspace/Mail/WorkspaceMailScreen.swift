import SwiftUI

/// Почта сохраняет собственную навигацию в пределах вкладки текущего входа.
struct WorkspaceMailScreen: View {
    let scopeID: WorkspaceSignedInScope.ID
    let source: WorkspaceMailSource

    var body: some View {
        WorkspaceMailInboxScreen(scopeID: scopeID, source: source)
            .id(scopeID)
    }
}

private struct WorkspaceMailInboxScreen: View {
    let source: WorkspaceMailSource
    @State private var model: WorkspaceMailModel
    @State private var reader: WorkspaceMailRow?
    @State private var showFolders = false
    @State private var showSearch = false
    @State private var composeRoute: WorkspaceMailComposeRoute?
    @State private var moveRoute: MoveRoute?
    @State private var deleteRoute: DeleteRoute?
    @State private var composeProblem: String?
    #if DEBUG
    @State private var fixtureOpened = false
    #endif
    @FocusState private var searchFocused: Bool
    @Environment(\.workspaceHistoryTabActive) private var tabActive
    @Environment(\.scenePhase) private var scene

    init(scopeID: WorkspaceSignedInScope.ID, source: WorkspaceMailSource) {
        self.source = source
        _model = State(initialValue: WorkspaceMailModel(scopeID: scopeID, source: source))
    }

    var body: some View {
        let inboxAttempt = model.inboxAttempt
        let pageAttempt = model.pageAttempt
        Group {
            if let reader {
                reading(model.rows.first { $0.id == reader.id } ?? reader)
            } else {
                VStack(spacing: 0) {
                    if model.isSelecting {
                        actionBar(rows: model.selectedRows, selection: true)
                    } else {
                        WorkspaceMailHeader(
                            title: title, leading: "line.3.horizontal", leadingLabel: "Mail folders",
                            onLeading: { showFolders = true }, onCompose: canCompose ? newMessage : nil
                        )
                    }
                    content
                }
            }
        }
        .foregroundStyle(WorkspaceColors.primaryText)
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .toolbar(.hidden, for: .navigationBar)
        .task(id: inboxAttempt) {
            await model.loadInbox(attempt: inboxAttempt)
            #if DEBUG
            openFixtureState()
            #endif
        }
        .task(id: pageAttempt) {
            if let pageAttempt { await model.loadNextPage(attempt: pageAttempt) }
        }
        .task(id: tabActive && scene == .active) {
            guard tabActive, scene == .active else { return }
            await observeChanges()
        }
        .onChange(of: model.isSelecting) {
            if !model.isSelecting { Task { await model.applyPendingRefresh() } }
        }
        .onChange(of: model.status) {
            if model.status == .denied {
                reader = nil
                composeRoute = nil
                showFolders = false
                moveRoute = nil
                deleteRoute = nil
            }
        }
        .fullScreenCover(isPresented: $showFolders) {
            WorkspaceMailFolders(
                model: model,
                source: source,
                open: { destination in
                    model.open(destination)
                    showSearch = false
                    showFolders = false
                },
                close: { showFolders = false }
            )
        }
        .fullScreenCover(item: $composeRoute, onDismiss: { Task { await model.refresh() } }) { route in
            if let composer = source.compose?.composer {
                WorkspaceMailComposer(source: composer, senders: route.senders,
                                      mailbox: route.mailbox, entry: route.entry,
                                      onClose: { composeRoute = nil })
            }
        }
        .sheet(item: $moveRoute) { route in
            NavigationStack {
                List(route.folders, id: \.id) { folder in
                    Button {
                        moveRoute = nil
                        run(.change(.move, destination: folder.id), on: route.rows, closeReader: true)
                    } label: {
                        Label(workspaceMailFolderTitle(folder), systemImage: workspaceMailFolderIcon(folder.kind))
                    }
                }
                .navigationTitle("Move to folder")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { moveRoute = nil } } }
            }
        }
        .alert("Delete permanently?", isPresented: Binding(
            get: { deleteRoute != nil },
            set: { if !$0 { deleteRoute = nil } }
        )) {
            Button("Delete permanently", role: .destructive) {
                guard let route = deleteRoute else { return }
                deleteRoute = nil
                run(.delete, on: route.rows, closeReader: true)
            }
            Button("Cancel", role: .cancel) {}
        } message: { Text("Deleted messages can’t be recovered.") }
        .alert("Mail", isPresented: Binding(
            get: { model.notice != nil || composeProblem != nil },
            set: { if !$0 { model.notice = nil; composeProblem = nil } }
        )) {
            Button("OK", role: .cancel) {}
        } message: { Text(verbatim: composeProblem ?? noticeText) }
    }

    #if DEBUG
    private func openFixtureState() {
        let arguments = ProcessInfo.processInfo.arguments
        guard arguments.contains("--mail-fixture"), model.status == .ready, !fixtureOpened else { return }
        fixtureOpened = true
        if arguments.contains("--mail-fixture-drawer") {
            showFolders = true
        } else if arguments.contains("--mail-fixture-selection"), let row = model.rows.first {
            model.toggleSelection(row)
        } else if arguments.contains("--mail-fixture-reader"), let row = model.rows.first {
            openReader(row)
        } else if arguments.contains("--mail-fixture-compose") {
            newMessage()
        }
    }
    #endif

    private func observeChanges() async {
        guard let subscribe = source.subscribe, let subscription = try? subscribe() else {
            await model.refresh(background: true)
            return
        }
        await withTaskCancellationHandler {
            defer { subscription.close() }
            await model.serverChanged()
            while !Task.isCancelled {
                do {
                    guard try await subscription.next() != nil else { return }
                    await model.serverChanged()
                } catch {
                    return
                }
            }
        } onCancel: { subscription.close() }
    }

    private var title: String {
        switch model.destination {
        case .starred: workspaceLocalized("Starred")
        case .drafts: workspaceLocalized("Drafts")
        case .outbox: workspaceLocalized("Outbox")
        default:
            if let folder = model.folder, folder.kind != .inbox { workspaceMailFolderTitle(folder) }
            else { workspaceLocalized("Mail") }
        }
    }

    private var canCompose: Bool {
        source.compose?.composer != nil && model.status != .denied && model.status != .loading
    }

    private var noticeText: String {
        switch model.notice {
        case .refresh: workspaceLocalized("Couldn’t load mail")
        case .write: workspaceLocalized("Couldn’t complete the mail action")
        case .uncertain: workspaceLocalized("The server may have applied the change. Check the refreshed list before trying again.")
        case let .partial(count):
            String(format: workspaceLocalized("Couldn’t update %lld messages"), Int64(count))
        case nil: ""
        }
    }

    @ViewBuilder
    private var content: some View {
        switch model.status {
        case .loading:
            status(.loading(title: workspaceLocalized("Loading mail")))
        case .unconfigured:
            VStack {
                status(.empty(
                    title: workspaceLocalized("Mail account isn’t set up"),
                    message: workspaceLocalized("Connect a mailbox to see your mail.")
                ))
                if source.connect != nil { Button("Connect mailbox") { showFolders = true } }
            }
            .padding(.bottom, 30)
        case .denied:
            status(.empty(title: workspaceLocalized("Mail access is unavailable"), message: nil))
        case .failed:
            status(.error(title: workspaceLocalized("Couldn’t load mail"), message: nil,
                          retryTitle: workspaceLocalized("Try again"), retry: model.retryInbox))
        case .ready:
            if !model.isSelecting && model.folder != nil { listControls }
            if showSearch && !model.isSelecting { searchBar }
            list
        }
    }

    private var listControls: some View {
        HStack(spacing: 8) {
            HStack(spacing: 1) {
                filterButton("All", unread: false)
                filterButton("Unread", unread: true)
            }
            .background(WorkspaceColors.Chat.rowFill, in: RoundedRectangle(cornerRadius: 6))
            .clipShape(RoundedRectangle(cornerRadius: 6))
            WorkspaceMailIconButton(icon: "magnifyingglass", title: "Search mail", filled: true) {
                showSearch.toggle()
                searchFocused = showSearch
                if !showSearch { model.search = "" }
            }
            Menu {
                Button { model.setUnreadOnly(false) } label: { Label("All", systemImage: "envelope") }
                Button { model.setUnreadOnly(true) } label: { Label("Unread", systemImage: "envelope.badge") }
                if let mailbox = model.mailboxID {
                    Button { model.open(.starred(mailbox)) } label: { Label("Starred", systemImage: "star") }
                }
                Button { Task { await model.refresh() } } label: { Label("Refresh mail", systemImage: "arrow.clockwise") }
            } label: { WorkspaceMailIcon(icon: "slider.horizontal.3", filled: true) }
            .accessibilityLabel("Mail filters")
            .disabled(model.busy)
        }
        .padding(.horizontal, 12)
        .padding(.top, 12)
        .padding(.bottom, 10)
    }

    private func filterButton(_ title: LocalizedStringKey, unread: Bool) -> some View {
        let active = model.unreadOnly == unread
        return Button {
            model.setUnreadOnly(unread)
        } label: {
            Text(title)
                .font(WorkspaceType.messengerListTitle)
                .foregroundStyle(active ? WorkspaceColors.primaryText : WorkspaceColors.secondaryText)
                .frame(maxWidth: .infinity, minHeight: 38)
                .background(active ? WorkspaceColors.Chat.reactionFill : .clear)
        }
        .buttonStyle(.plain)
        .disabled(model.busy)
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    private var searchBar: some View {
        @Bindable var model = model
        return VStack(alignment: .leading, spacing: 4) {
            TextField("Search mail", text: $model.search)
                .textInputAutocapitalization(.never)
                .focused($searchFocused)
                .submitLabel(.search)
                .padding(10)
                .background(WorkspaceColors.Chat.rowFill, in: RoundedRectangle(cornerRadius: 8))
            Text("Searches loaded messages")
                .font(.caption)
                .foregroundStyle(WorkspaceColors.secondaryText)
        }
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
    }

    private var list: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                switch model.destination {
                case let .drafts(id): draftRows(id)
                case let .outbox(id): outgoingRows(id)
                default: messageRows
                }
                paging
            }
            .padding(.horizontal, 12)
        }
        .refreshable { await model.refresh() }
        .scrollDismissesKeyboard(.interactively)
        .accessibilityIdentifier("workspace.mail.inbox")
    }

    private var messageRows: some View {
        let rows = model.visibleRows
        let calendar = Calendar.current
        return Group {
            if rows.isEmpty && !model.hasMore {
                Text(model.search.isEmpty ? "No messages" : "No search results")
                    .foregroundStyle(WorkspaceColors.secondaryText)
                    .frame(maxWidth: .infinity)
                    .padding(.top, 48)
            }
            ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                let previous = index > 0 ? rows[index - 1].date : nil
                if let day = row.date, previous.map({ !calendar.isDate($0, inSameDayAs: day) }) ?? true {
                    dayTitle(day, calendar: calendar)
                        .font(.custom("Inter-Medium", size: 16, relativeTo: .callout))
                        .foregroundStyle(WorkspaceColors.secondaryText)
                        .accessibilityAddTraits(.isHeader)
                        .padding(.top, index == 0 ? 0 : 16)
                        .padding(.bottom, 12)
                } else if index > 0, !model.selected.contains(row.id), !model.selected.contains(rows[index - 1].id) {
                    Divider()
                }
                WorkspaceMailRowView(
                    row: row, selecting: model.isSelecting, selected: model.selected.contains(row.id),
                    open: { model.isSelecting ? model.toggleSelection(row) : openReader(row) },
                    select: { model.toggleSelection(row) },
                    star: { run(.change(row.isStarred ? .unstar : .star), on: [row]) }
                )
                .disabled(model.busy)
            }
        }
    }

    private func draftRows(_ mailbox: String) -> some View {
        Group {
            if model.drafts.isEmpty { emptyRows("No drafts") }
            ForEach(model.drafts) { row in
                Button { startCompose(.draft(id: row.id), mailbox: mailbox) } label: {
                    auxiliaryRow(subject: row.form.subject, detail: row.form.to.joined(separator: ", "))
                }
                .buttonStyle(.plain)
                Divider()
            }
        }
    }

    private func outgoingRows(_ mailbox: String) -> some View {
        Group {
            if model.outgoing.isEmpty { emptyRows("Outbox is empty") }
            ForEach(model.outgoing) { row in
                VStack(alignment: .leading, spacing: 6) {
                    auxiliaryRow(subject: row.subject, detail: row.recipients.joined(separator: ", "))
                    Text(row.failed ? "Delivery failed" : "Queued").font(.caption)
                    if row.failed {
                        Button("Copy to draft") { copyFailed(row, mailbox: mailbox) }.padding(.bottom, 12)
                    }
                }
                Divider()
            }
        }
    }

    private func auxiliaryRow(subject: String, detail: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(verbatim: workspaceMailSubject(subject)).font(WorkspaceType.messengerListTitle)
            Text(verbatim: detail).foregroundStyle(WorkspaceColors.secondaryText).font(WorkspaceType.messageBody)
        }
        .frame(maxWidth: .infinity, minHeight: 52, alignment: .leading)
        .contentShape(Rectangle())
    }

    private func emptyRows(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .foregroundStyle(WorkspaceColors.secondaryText)
            .frame(maxWidth: .infinity)
            .padding(.top, 48)
    }

    private func reading(_ row: WorkspaceMailRow) -> some View {
        VStack(spacing: 0) {
            WorkspaceMailHeader(
                title: workspaceLocalized("Message"), leading: "chevron.left", leadingLabel: "Back",
                onLeading: { reader = nil }, onCompose: canCompose ? newMessage : nil
            )
            if row.change != nil { actionBar(rows: [row], selection: false) }
            WorkspaceMailReader(row: row, opened: {
                if !row.isRead, row.change != nil { run(.change(.read), on: [row]) }
            }) { mode in
                guard let message = row.message else { return }
                startCompose(.reply(message, mode), mailbox: row.mailboxID ?? model.mailboxID)
            }
            .id(row.id)
        }
    }

    private func openReader(_ row: WorkspaceMailRow) {
        searchFocused = false
        reader = row
    }

    private func actionBar(rows: [WorkspaceMailRow], selection: Bool) -> some View {
        let mailbox = rows.first?.mailboxID ?? model.mailboxID
        let folders = model.catalog?.folders.filter { $0.mailbox == mailbox } ?? []
        let currentFolders = Set(rows.compactMap(\.folderID) + [model.folder?.id].compactMap { $0 })
        let archive = folders.first { $0.kind == .archive && !currentFolders.contains($0.id) }
        let spam = folders.first { $0.kind == .spam && !currentFolders.contains($0.id) }
        let trash = folders.first { $0.kind == .trash }
        let inTrash = trash.map { currentFolders == [$0.id] } ?? false
        let canTrash = trash.map { inTrash || !currentFolders.contains($0.id) } ?? false
        let anyUnread = rows.contains { !$0.isRead }
        let allStarred = rows.allSatisfy(\.isStarred)
        let destinations = folders.filter {
            !currentFolders.contains($0.id) && $0.kind != .drafts && $0.kind != .sent
        }
        return HStack(spacing: 0) {
            if selection {
                WorkspaceMailIconButton(icon: "chevron.left", title: "Cancel selection") { model.finishSelection() }
                Spacer(minLength: 0)
            }
            if inTrash {
                WorkspaceMailIconButton(icon: "arrow.uturn.backward", title: "Restore") {
                    run(.change(.restore), on: rows, closeReader: true)
                }
                .disabled(rows.isEmpty || model.busy)
            } else {
                WorkspaceMailIconButton(icon: "archivebox", title: "Archive") {
                    if let archive { run(.change(.move, destination: archive.id), on: rows, closeReader: true) }
                }
                .disabled(rows.isEmpty || archive == nil || model.busy)
            }
            WorkspaceMailIconButton(icon: anyUnread ? "envelope.badge" : "envelope",
                                    title: anyUnread ? "Mark as read" : "Mark as unread") {
                run(.change(anyUnread ? .read : .unread), on: rows)
            }
            .disabled(rows.isEmpty || model.busy)
            WorkspaceMailIconButton(icon: "exclamationmark.octagon", title: "Move to spam") {
                if let spam { run(.change(.move, destination: spam.id), on: rows, closeReader: true) }
            }
            .disabled(rows.isEmpty || spam == nil || model.busy)
            WorkspaceMailIconButton(icon: "trash", title: inTrash ? "Delete permanently" : "Move to trash",
                                    color: WorkspaceColors.error) {
                if inTrash { deleteRoute = DeleteRoute(rows: rows) }
                else { run(.change(.trash), on: rows, closeReader: true) }
            }
            .disabled(rows.isEmpty || !canTrash || model.busy)
            if !selection {
                Spacer(minLength: 0)
                WorkspaceMailIconButton(icon: allStarred ? "star.fill" : "star",
                                        title: allStarred ? "Remove star" : "Star") {
                    run(.change(allStarred ? .unstar : .star), on: rows)
                }
                .disabled(rows.isEmpty || model.busy)
            }
            Menu {
                if selection {
                    Button("Select all loaded messages") { model.selectVisibleRows() }
                    Button(allStarred ? "Remove star" : "Star") {
                        run(.change(allStarred ? .unstar : .star), on: rows)
                    }
                    .disabled(rows.isEmpty)
                }
                Button("Move to folder") { moveRoute = MoveRoute(rows: rows, folders: destinations) }
                    .disabled(rows.isEmpty || destinations.isEmpty)
            } label: { WorkspaceMailIcon(icon: "ellipsis") }
            .accessibilityLabel("More mail actions")
            .disabled(model.busy)
        }
        .padding(.horizontal, 8)
        .padding(.bottom, selection ? 10 : 4)
    }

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
            WorkspaceScreenStatus(state: .error(title: workspaceLocalized("Couldn’t load more mail"),
                message: nil, retryTitle: workspaceLocalized("Try again"), retry: model.requestNextPage))
        case .idle: EmptyView()
        }
    }

    private func status(_ state: WorkspaceScreenStatus.State) -> some View {
        WorkspaceScreenStatus(state: state)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func run(_ command: WorkspaceMailModel.Command, on rows: [WorkspaceMailRow], closeReader: Bool = false) {
        let currentReader = reader?.id
        Task {
            guard await model.execute(command, rows: rows),
                  var current = reader, current.id == currentReader else { return }
            if closeReader {
                reader = nil
            } else if case let .change(action, _) = command {
                switch action {
                case .read: current.isRead = true
                case .unread: current.isRead = false
                case .star: current.isStarred = true
                case .unstar: current.isStarred = false
                default: return
                }
                reader = current
            }
        }
    }

    private func newMessage() { startCompose(.new, mailbox: model.mailboxID) }

    private func startCompose(_ entry: WorkspaceMailComposeEntry, mailbox: String?) {
        guard let source = source.compose, source.composer != nil else { return }
        Task {
            do {
                let senders = try await source.senders()
                guard model.status != .denied, composeRoute == nil else { return }
                let preferred = switch entry {
                case .draft, .copy: mailbox
                case .new, .reply: senders.first { $0.id == mailbox }?.id ?? senders.first?.id
                }
                guard let selected = preferred else {
                    composeProblem = workspaceLocalized("Connect a mailbox to send mail.")
                    return
                }
                composeRoute = WorkspaceMailComposeRoute(mailbox: selected, senders: senders, entry: entry)
            } catch { composeProblem = workspaceLocalized("Couldn’t load mail") }
        }
    }

    private func copyFailed(_ row: WorkspaceOutgoingRow, mailbox: String) {
        guard let source = source.compose else { return }
        Task {
            do {
                let copy = try await source.copy(mailbox, row.id)
                startCompose(.copy(form: copy), mailbox: mailbox)
            } catch {
                if let error = error as? MobileMailError, case .Unsupported = error {
                    composeProblem = workspaceLocalized("This message can’t be copied as text.")
                } else {
                    composeProblem = workspaceLocalized("Couldn’t complete the mail action")
                }
            }
        }
    }
}

private struct WorkspaceMailComposeRoute: Identifiable {
    let id = UUID()
    let mailbox: String
    let senders: [WorkspaceMailSender]
    let entry: WorkspaceMailComposeEntry
}

private struct MoveRoute: Identifiable {
    let id = UUID()
    let rows: [WorkspaceMailRow]
    let folders: [MobileMailFolder]
}

private struct DeleteRoute {
    let rows: [WorkspaceMailRow]
}

/// Строка из макета. Долгое нажатие включает выбор, а звезда остаётся отдельной кнопкой.
private struct WorkspaceMailRowView: View {
    let row: WorkspaceMailRow
    let selecting: Bool
    let selected: Bool
    let open: () -> Void
    let select: () -> Void
    let star: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            if selecting {
                Image(systemName: selected ? "checkmark.square.fill" : "square")
                    .font(.system(size: 16))
                    .foregroundStyle(selected ? WorkspaceColors.accent : WorkspaceColors.secondaryText)
                    .accessibilityHidden(true)
            }
            Circle()
                .fill(row.isRead ? Color.clear : Color.red)
                .frame(width: 8, height: 8)
                .padding(.trailing, 4)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 12) {
                    WorkspaceMailAvatar(name: row.from)
                    Text(verbatim: row.from)
                        .font(.custom(row.isRead ? "Inter-Regular" : "Inter-Bold", size: 14, relativeTo: .subheadline))
                        .lineLimit(1)
                    Spacer(minLength: 0)
                }
                .padding(.trailing, row.change == nil ? 0 : 38)
                .padding(.bottom, 5)
                Text(verbatim: workspaceMailSubject(row.subject))
                    .font(WorkspaceType.messageBody)
                    .lineLimit(1)
                HStack(spacing: 8) {
                    Text(verbatim: row.preview ?? "").lineLimit(1)
                    Spacer(minLength: 0)
                    if let date = row.date { Text(date, style: .time).fixedSize() }
                }
                .font(WorkspaceType.messageBody)
                .foregroundStyle(WorkspaceColors.secondaryText)
            }
        }
        .padding(8)
        .frame(minHeight: 92)
        .contentShape(Rectangle())
        .background(selected ? WorkspaceColors.Chat.rowFill : .clear, in: RoundedRectangle(cornerRadius: 8))
        .onTapGesture(perform: open)
        .onLongPressGesture(perform: select)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityAction { open() }
        .accessibilityAction(named: Text("Select message")) { select() }
        .accessibilityValue(row.isRead ? Text(verbatim: "") : Text("Unread"))
        .accessibilityIdentifier("workspace.mail.message-row")
        .overlay(alignment: .topTrailing) {
            if row.change != nil {
                WorkspaceMailIconButton(icon: row.isStarred ? "star.fill" : "star",
                                        title: row.isStarred ? "Remove star" : "Star", action: star)
                    .padding(.trailing, 2)
                    .padding(.top, 2)
                    .opacity(selecting ? 0.8 : 1)
                    .allowsHitTesting(!selecting)
                    .accessibilityHidden(selecting)
            }
        }
    }
}

struct WorkspaceMailHeader: View {
    let title: String
    let leading: String
    let leadingLabel: LocalizedStringKey
    let onLeading: () -> Void
    var onCompose: (() -> Void)? = nil

    var body: some View {
        ZStack {
            Text(verbatim: title)
                .font(.custom("Inter-Medium", size: 16, relativeTo: .callout))
                .lineLimit(1)
                .padding(.horizontal, 54)
                .accessibilityAddTraits(.isHeader)
            HStack {
                WorkspaceMailIconButton(icon: leading, title: leadingLabel, action: onLeading)
                Spacer()
                if let onCompose {
                    WorkspaceMailIconButton(icon: "plus", title: "New message", filled: true,
                                            color: WorkspaceColors.background, fill: WorkspaceColors.accent,
                                            action: onCompose)
                }
            }
        }
        .frame(minHeight: 56)
        .padding(.horizontal, 12)
    }
}

struct WorkspaceMailIcon: View {
    let icon: String
    var filled = false
    var color = WorkspaceColors.secondaryText
    var fill = WorkspaceColors.Chat.rowFill

    var body: some View {
        Image(systemName: icon)
            .font(.system(size: 19, weight: .light))
            .foregroundStyle(color)
            .frame(width: 40, height: 40)
            .background(filled ? fill : .clear, in: RoundedRectangle(cornerRadius: 8))
            .contentShape(Rectangle())
    }
}

struct WorkspaceMailIconButton: View {
    let icon: String
    let title: LocalizedStringKey
    var filled = false
    var color = WorkspaceColors.secondaryText
    var fill = WorkspaceColors.Chat.rowFill
    let action: () -> Void
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        Button(action: action) {
            WorkspaceMailIcon(icon: icon, filled: filled, color: color, fill: fill)
                .opacity(enabled ? 1 : 0.35)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(title))
    }
}

struct WorkspaceMailAvatar: View {
    let name: String
    var size: CGFloat = 32

    var body: some View {
        let colors: [Color] = [.blue, .purple, .orange, .teal, .green, .indigo]
        let index = name.unicodeScalars.reduce(0) { ($0 + Int($1.value)) % colors.count }
        Text(verbatim: name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(1).uppercased())
            .font(.system(size: size / 2.25, weight: .medium))
            .foregroundStyle(.white)
            .frame(width: size, height: size)
            .background(colors[index], in: Circle())
            .accessibilityHidden(true)
    }
}

func workspaceMailSubject(_ subject: String?) -> String {
    guard let subject, !subject.isEmpty else { return workspaceLocalized("No subject") }
    return subject
}
