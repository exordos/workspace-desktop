import SwiftUI

/// Показывает подключённые ящики и папки из каталога текущего входа.
struct WorkspaceMailFolders: View {
    let model: WorkspaceMailModel
    let source: WorkspaceMailSource
    let open: (WorkspaceMailDestination) -> Void
    let close: () -> Void
    @State private var expanded = Set<String>()
    @State private var connection = false
    @State private var create: MobileMailbox?
    @State private var folderName = ""
    @State private var clearing: MobileMailFolder?

    var body: some View {
        VStack(spacing: 0) {
            WorkspaceMailHeader(title: workspaceLocalized("Mail"), leading: "chevron.left",
                                leadingLabel: "Back", onLeading: close)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 10) {
                    if let catalog = model.catalog {
                        if catalog.folders.contains(where: { $0.mailbox == nil }) {
                            mailboxSection(id: nil, title: workspaceLocalized("Workspace"), mailbox: nil, catalog: catalog)
                        }
                        ForEach(catalog.mailboxes, id: \.id) { mailbox in
                            mailboxSection(id: mailbox.id, title: mailbox.address ?? workspaceLocalized("Mailbox"),
                                           mailbox: mailbox, catalog: catalog)
                        }
                    }
                    if source.connect != nil {
                        Button { connection = true } label: {
                            Label("Connect mailbox", systemImage: "plus")
                                .font(WorkspaceType.messageBody)
                                .frame(maxWidth: .infinity, minHeight: 44)
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("workspace.mail.connect")
                    }
                }
                .padding(12)
            }
            .refreshable { await model.refresh() }
        }
        .foregroundStyle(WorkspaceColors.primaryText)
        .background { WorkspaceColors.Chat.rowFill.ignoresSafeArea() }
        .accessibilityIdentifier("workspace.mail.folders")
        .onAppear {
            let id = model.mailboxID ?? (model.folder == nil ? model.catalog?.mailboxes.first?.id : nil)
            expanded.insert(id ?? "")
        }
        .sheet(isPresented: $connection) {
            WorkspaceMailboxConnect(add: model.connect)
        }
        .alert("New folder", isPresented: Binding(
            get: { create != nil },
            set: { if !$0 { create = nil } }
        )) {
            TextField("Folder name", text: $folderName)
            Button("Create") {
                guard let id = create?.id else { return }
                let name = folderName.trimmingCharacters(in: .whitespacesAndNewlines)
                create = nil
                Task { _ = await model.createFolder(mailbox: id, name: name) }
            }
            .disabled(folderName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            Button("Cancel", role: .cancel) {}
        }
        .alert("Empty trash?", isPresented: Binding(
            get: { clearing != nil },
            set: { if !$0 { clearing = nil } }
        )) {
            Button("Empty trash", role: .destructive) {
                guard let folder = clearing else { return }
                clearing = nil
                Task { await model.clearTrash(folder) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { Text("Deleted messages can’t be recovered.") }
        .overlay(alignment: .bottom) {
            if model.busy {
                ProgressView()
                    .padding(14)
                    .background(.regularMaterial, in: Capsule())
            } else if let notice = model.notice {
                Button {
                    model.notice = nil
                } label: {
                    Text(verbatim: drawerNotice(notice))
                        .multilineTextAlignment(.leading)
                        .padding(14)
                        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
                }
                .buttonStyle(.plain)
                .padding()
            }
        }
    }

    private func mailboxSection(id: String?, title: String, mailbox: MobileMailbox?,
                                catalog: MobileMailCatalog) -> some View {
        let folders = catalog.folders.filter { $0.mailbox == id }.sorted {
            let first = workspaceMailFolderOrder($0.kind)
            let second = workspaceMailFolderOrder($1.kind)
            return first == second ? $0.name.localizedStandardCompare($1.name) == .orderedAscending : first < second
        }
        let key = id ?? ""
        let isExpanded = expanded.contains(key)
        let unread = folders.reduce(UInt64(0)) { $0 + min($1.unreadCount, UInt64.max - $0) }
        return VStack(spacing: 4) {
            Button {
                if !expanded.insert(key).inserted { expanded.remove(key) }
            } label: {
                HStack(spacing: 10) {
                    Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                        .foregroundStyle(WorkspaceColors.secondaryText)
                        .frame(width: 18)
                    WorkspaceMailAvatar(name: title, size: 28)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(verbatim: title).lineLimit(1)
                        if let mailbox, let status = mailboxStatus(mailbox) {
                            Text(status).font(.caption).foregroundStyle(WorkspaceColors.secondaryText)
                        }
                    }
                    Spacer()
                    unreadBadge(unread)
                }
                .font(WorkspaceType.messageBody)
                .padding(.horizontal, 12)
                .frame(minHeight: 30)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(isExpanded ? Text("Expanded") : Text("Collapsed"))

            if isExpanded {
                VStack(spacing: 0) {
                    ForEach(folders, id: \.id) { folder in
                        let destination: WorkspaceMailDestination = if folder.kind == .drafts,
                            let id, source.compose != nil { .drafts(id) } else { .folder(folder.id) }
                        folderRow(workspaceMailFolderTitle(folder), icon: workspaceMailFolderIcon(folder.kind),
                                  destination: destination, unread: folder.unreadCount,
                                  trash: folder.kind == .trash ? folder : nil)
                        Divider()
                        if folder.kind == .inbox, let id {
                            folderRow(workspaceLocalized("Starred"), icon: "star", destination: .starred(id))
                            Divider()
                        }
                    }
                    if let id, source.compose != nil {
                        if !folders.contains(where: { $0.kind == .inbox }) {
                            folderRow(workspaceLocalized("Starred"), icon: "star", destination: .starred(id))
                            Divider()
                        }
                        folderRow(workspaceLocalized("Outbox"), icon: "tray.and.arrow.up", destination: .outbox(id))
                        Divider()
                    }
                    if let mailbox, source.createFolder != nil, !mailbox.disabled {
                        Button {
                            create = mailbox
                            folderName = ""
                        } label: {
                            Label("New folder", systemImage: "plus")
                                .foregroundStyle(WorkspaceColors.secondaryText)
                                .frame(maxWidth: .infinity, minHeight: 42)
                        }
                        .font(WorkspaceType.messageBody)
                        .buttonStyle(.plain)
                        .disabled(model.busy)
                    }
                }
            }
        }
    }

    private func folderRow(_ title: String, icon: String, destination: WorkspaceMailDestination,
                           unread: UInt64 = 0, trash: MobileMailFolder? = nil) -> some View {
        let selected = model.destination == destination
        return HStack(spacing: 10) {
            Button { open(destination) } label: {
                HStack(spacing: 10) {
                    Image(systemName: icon)
                        .font(.system(size: 18, weight: .light))
                        .foregroundStyle(trash != nil ? WorkspaceColors.error
                            : selected ? WorkspaceColors.primaryText : WorkspaceColors.secondaryText)
                        .frame(width: 26)
                    Text(verbatim: title)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    unreadBadge(unread)
                }
                .frame(maxWidth: .infinity, minHeight: 41, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityAddTraits(selected ? .isSelected : [])
            .disabled(model.busy)
            if let trash {
                Button("Empty") { clearing = trash }
                    .buttonStyle(.plain)
                    .foregroundStyle(WorkspaceColors.secondaryText)
                    .disabled(model.busy)
            }
        }
        .padding(.horizontal, 12)
        .font(WorkspaceType.messageBody)
        .background(selected ? WorkspaceColors.Chat.reactionFill : .clear, in: RoundedRectangle(cornerRadius: 8))
    }

    @ViewBuilder
    private func unreadBadge(_ count: UInt64) -> some View {
        if count > 0 {
            Text(count, format: .number)
                .font(WorkspaceType.messageBody)
                .foregroundStyle(.white)
                .padding(.horizontal, 4)
                .background(.red, in: Capsule())
                .accessibilityLabel("Unread")
        }
    }

    private func mailboxStatus(_ mailbox: MobileMailbox) -> LocalizedStringKey? {
        if mailbox.disabled { return "Disabled" }
        switch mailbox.status {
        case .active: return nil
        case .new, .syncing: return "Synchronizing mailbox"
        case .error: return "Mailbox error"
        case .unknown: return "Mailbox status unavailable"
        }
    }

    private func drawerNotice(_ notice: WorkspaceMailModel.Notice) -> String {
        switch notice {
        case .refresh: workspaceLocalized("Couldn’t load mail")
        case .write: workspaceLocalized("Couldn’t complete the mail action")
        case .uncertain: workspaceLocalized("The server may have applied the change. Check the refreshed list before trying again.")
        case let .partial(count):
            String(format: workspaceLocalized("Couldn’t update %lld messages"), Int64(count))
        }
    }
}

private struct WorkspaceMailboxConnect: View {
    let add: (MobileMailboxConnection) async -> Bool
    @Environment(\.dismiss) private var dismiss
    @State private var attemptID = UUID().uuidString
    @State private var email = ""
    @State private var username = ""
    @State private var password = ""
    @State private var imap = Endpoint(port: "993", implicit: true)
    @State private var smtp = Endpoint(port: "587", implicit: false)
    @State private var busy = false
    @State private var failed = false

    private struct Endpoint {
        var host = ""
        var port: String
        var implicit: Bool

        var connection: MobileMailboxEndpoint? {
            let server = host.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !server.isEmpty, let port = UInt16(port), port > 0 else { return nil }
            return MobileMailboxEndpoint(host: server, port: port, tls: implicit ? .implicit : .startTls)
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Mailbox") {
                    TextField("Email address", text: $email)
                        .keyboardType(.emailAddress)
                        .textContentType(.emailAddress)
                        .textInputAutocapitalization(.never)
                    TextField("Username (optional)", text: $username)
                        .textInputAutocapitalization(.never)
                    SecureField("Password", text: $password)
                        .textContentType(.password)
                }
                endpoint("Incoming mail (IMAP)", $imap)
                endpoint("Outgoing mail (SMTP)", $smtp)
                if failed { Text("Couldn’t connect the mailbox").foregroundStyle(WorkspaceColors.error) }
            }
            .disabled(busy)
            .autocorrectionDisabled()
            .navigationTitle("Connect mailbox")
            .navigationBarTitleDisplayMode(.inline)
            .interactiveDismissDisabled(busy)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() }.disabled(busy) }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Connect") {
                        if let connection { submit(connection) }
                    }
                    .disabled(connection == nil || busy)
                }
            }
        }
    }

    private func endpoint(_ title: LocalizedStringKey, _ fields: Binding<Endpoint>) -> some View {
        Section(title) {
            TextField("Server", text: fields.host)
                .keyboardType(.URL)
                .textInputAutocapitalization(.never)
            TextField("Port", text: fields.port)
                .keyboardType(.numberPad)
            Picker("Encryption", selection: fields.implicit) {
                Text("TLS").tag(true)
                Text("STARTTLS").tag(false)
            }
        }
    }

    private var connection: MobileMailboxConnection? {
        let address = email.trimmingCharacters(in: .whitespacesAndNewlines)
        let login = username.trimmingCharacters(in: .whitespacesAndNewlines)
        guard address.contains("@"), !password.isEmpty,
              let incoming = imap.connection, let outgoing = smtp.connection else { return nil }
        return MobileMailboxConnection(id: attemptID, email: address, username: login.isEmpty ? nil : login,
                                       password: password, imap: incoming, smtp: outgoing)
    }

    private func submit(_ connection: MobileMailboxConnection) {
        busy = true
        failed = false
        Task {
            let connected = await add(connection)
            busy = false
            if connected {
                password = ""
                dismiss()
            } else {
                failed = true
            }
        }
    }
}

func workspaceMailFolderTitle(_ folder: MobileMailFolder) -> String {
    switch folder.kind {
    case .inbox: workspaceLocalized("Inbox")
    case .sent: workspaceLocalized("Sent")
    case .drafts: workspaceLocalized("Drafts")
    case .archive: workspaceLocalized("Archive")
    case .spam: workspaceLocalized("Spam")
    case .trash: workspaceLocalized("Trash")
    case .custom, .unknown: folder.name
    }
}

func workspaceMailFolderIcon(_ kind: MobileMailFolderKind) -> String {
    switch kind {
    case .inbox: "envelope"
    case .sent: "paperplane"
    case .drafts: "pencil"
    case .archive: "archivebox"
    case .spam: "exclamationmark.octagon"
    case .trash: "trash"
    case .custom, .unknown: "folder"
    }
}

private func workspaceMailFolderOrder(_ kind: MobileMailFolderKind) -> Int {
    switch kind {
    case .inbox: 0
    case .sent: 1
    case .drafts: 2
    case .archive: 3
    case .spam: 4
    case .trash: 5
    case .custom, .unknown: 6
    }
}
