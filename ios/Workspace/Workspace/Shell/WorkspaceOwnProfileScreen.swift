import Observation
import PhotosUI
import SwiftUI

/// Действия профиля используют тот же вход, что и открытая вкладка.
struct WorkspaceOwnProfileSource {
    let profile: () async throws -> MobileOwnProfile
    let avatar: () async throws -> Data?
    let identity: () async throws -> MobileOwnIdentity
    let saveStatus: (String, String, Bool) async throws -> MobileOwnProfile
    let saveIdentity: (MobileOwnIdentity, MobileOwnIdentity) async throws -> MobileOwnIdentity
    let saveAvatar: (Data?) async throws -> MobileOwnProfile

    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        Self(
            profile: { try await auth.loadOwnProfile(owner: owner, generation: generation) },
            avatar: { try await auth.loadOwnAvatar(owner: owner, generation: generation) },
            identity: { try await auth.loadOwnIdentity(owner: owner, generation: generation) },
            saveStatus: { text, emoji, away in
                try await auth.setOwnStatus(owner: owner, generation: generation, text: text, emoji: emoji, away: away)
            },
            saveIdentity: { baseline, fields in
                try await auth.setOwnIdentity(owner: owner, generation: generation, baseline: baseline, fields: fields)
            },
            saveAvatar: { photo in
                try await auth.setOwnAvatar(owner: owner, generation: generation, photo: photo)
            }
        )
    }
}

/// Хранит общую для аватарки вкладки и экрана копию профиля текущей сессии.
@MainActor @Observable
final class WorkspaceProfileModel {
    let source: WorkspaceOwnProfileSource?
    private(set) var details: MobileOwnProfile?
    private(set) var avatar: UIImage?
    private(set) var loadingFailed = false
    private var avatarRevision = 0
    private var savingAvatar = false
    private var identityRevision = 0

    init(source: WorkspaceOwnProfileSource?) {
        self.source = source
    }

    /// Поздний ответ чтения не перезаписывает результат сохранения.
    func load() async {
        guard let source, details == nil else { return }
        loadingFailed = false
        do {
            let profile = try await source.profile()
            try Task.checkCancellation()
            if details == nil { details = profile }
        } catch {
            if !Task.isCancelled { loadingFailed = true }
        }
    }

    func loadAvatar() async {
        guard let source else { return }
        let revision = avatarRevision
        do {
            let bytes = try await source.avatar()
            try Task.checkCancellation()
            guard revision == avatarRevision, !savingAvatar else { return }
            avatar = bytes.flatMap { UIImage(data: $0) }
        } catch {}
    }

    func saveStatus(text: String, emoji: String, away: Bool) async throws {
        guard let source else { return }
        let profile = try await source.saveStatus(text, emoji, away)
        try Task.checkCancellation()
        if details == nil { details = profile }
        details?.statusText = profile.statusText
        details?.statusEmoji = profile.statusEmoji
        details?.presence = profile.presence
    }

    func saveAvatar(_ bytes: Data?) async throws {
        guard let source else { return }
        avatarRevision += 1
        savingAvatar = true
        defer {
            avatarRevision += 1
            savingAvatar = false
        }
        let profile = try await source.saveAvatar(bytes)
        try Task.checkCancellation()
        if details == nil { details = profile }
        details?.hasAvatar = profile.hasAvatar
        avatar = bytes.flatMap { UIImage(data: $0) }
    }

    func refreshAfterIdentityEdit(_ identity: MobileOwnIdentity) async {
        identityRevision += 1
        let revision = identityRevision
        if let source, let profile = try? await source.profile(), !Task.isCancelled {
            guard revision == identityRevision else { return }
            details?.displayName = profile.displayName
        } else if !Task.isCancelled {
            guard revision == identityRevision else { return }
            let name = [identity.firstName, identity.lastName].compactMap { $0 }.joined(separator: " ")
            details?.displayName = name.isEmpty ? identity.username : name
        }
    }
}

/// Рисует фото и одинаковый резервный вариант в навигации и карточке.
struct WorkspaceProfileAvatar: View {
    let image: UIImage?
    let size: CGFloat

    var body: some View {
        Group {
            if let image {
                Image(uiImage: image).resizable().scaledToFill()
            } else {
                Image(systemName: "person.crop.circle.fill")
                    .resizable()
                    .foregroundStyle(WorkspaceColors.secondaryText)
            }
        }
        .frame(width: size, height: size)
        .clipShape(Circle())
        .accessibilityHidden(true)
    }

    /// Системная вкладка принимает изображение с уже заданным размером и кругом.
    @MainActor static func tabIcon(_ image: UIImage) -> Image? {
        let renderer = ImageRenderer(content: Self(image: image, size: 26))
        renderer.scale = 3
        return renderer.uiImage.map { Image(uiImage: $0.withRenderingMode(.alwaysOriginal)) }
    }
}

/// Корень профиля повторяет группы мобильного макета и открывает связанные экраны.
struct WorkspaceOwnProfileScreen: View {
    let scope: WorkspaceSignedInScope
    let model: WorkspaceProfileModel
    var folders: WorkspaceFolderChannelModel?
    var onClearCache: (() -> Void)?
    var onSignOut: (() -> Void)?
    var onShowAccounts: (() -> Void)?

    @State private var statusText = ""
    @State private var emoji = ""
    @State private var away = false
    @State private var statusRequest: StatusRequest?
    @State private var showEmoji = false
    @State private var confirmClearCache = false
    @State private var confirmSignOut = false
    @State private var statusFailed = false

    private struct StatusRequest: Identifiable {
        let id = UUID()
        let text: String
        let emoji: String
        let away: Bool
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                WorkspaceProfileHeader(model: model, fallback: scope.projectName)
                if model.source != nil {
                    Divider()
                    statusEditor
                }
                if let onShowAccounts {
                    Divider()
                    Button(action: onShowAccounts) {
                        row("Organizations", icon: "building.2", indicator: "chevron.down")
                    }
                    .buttonStyle(.plain)
                }
                section("Account details") {
                    NavigationLink {
                        Form {
                            LabeledContent("Project", value: scope.projectName)
                            LabeledContent("Current server", value: scope.id.owner.server)
                            if let email = model.details?.email { LabeledContent("Email", value: email) }
                        }
                        .workspaceNavigationTitle("Current server")
                        .navigationBarTitleDisplayMode(.inline)
                    } label: {
                        row("Current server", icon: "server.rack", subtitle: scope.id.owner.server)
                    }
                    if model.source != nil {
                        Divider()
                        NavigationLink {
                            WorkspacePersonalProfileScreen(scope: scope, model: model)
                        } label: {
                            row("Personal information", icon: "person.circle")
                        }
                    }
                }
                section("Preferences") {
                    NavigationLink {
                        WorkspaceProfileSettingsScreen()
                    } label: {
                        row("Settings", icon: "gearshape", localizedSubtitle: "Language and auto sign-out")
                    }
                    Divider()
                    NavigationLink {
                        WorkspaceProfileAppearanceScreen(folders: folders, scopeID: scope.id)
                    } label: {
                        row("Appearance", icon: "paintbrush", localizedSubtitle: "Theme, folders and chat density")
                    }
                }
                section("App version") {
                    NavigationLink {
                        WorkspaceProfileAboutScreen()
                    } label: {
                        row("App version", icon: "info.circle", subtitle: WorkspaceProfileAboutScreen.version)
                    }
                    Divider()
                    ShareLink(item: WorkspaceProfileAboutScreen.diagnostics) {
                        row("Diagnostics", icon: "doc.text", indicator: "square.and.arrow.up")
                    }
                }
                if let onClearCache {
                    Divider()
                    Button { confirmClearCache = true } label: {
                        row("Clear cache", icon: "trash", indicator: "chevron.right")
                    }
                    .buttonStyle(.plain)
                    .confirmationDialog("Clear recoverable cache?", isPresented: $confirmClearCache, titleVisibility: .visible) {
                        Button("Clear cache", role: .destructive, action: onClearCache)
                    } message: {
                        Text("Messages will be loaded again. Drafts and accounts will be kept.")
                    }
                }
                if let onSignOut {
                    Divider()
                    Button(role: .destructive) { confirmSignOut = true } label: {
                        Label("Sign out", systemImage: "rectangle.portrait.and.arrow.right")
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            .foregroundStyle(WorkspaceColors.error)
                    }
                    .buttonStyle(.plain)
                    .confirmationDialog("Sign out of this organization?", isPresented: $confirmSignOut, titleVisibility: .visible) {
                        Button("Sign out", role: .destructive, action: onSignOut)
                    }
                }
            }
            .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
            .padding(.vertical, 12)
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .workspaceNavigationTitle("My profile")
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: model.details != nil, initial: true) { _, available in
            if available { syncStatus() }
        }
        .task(id: statusRequest?.id) {
            guard let request = statusRequest else { return }
            do {
                try await model.saveStatus(text: request.text, emoji: request.emoji, away: request.away)
                syncStatus()
            } catch {
                if !Task.isCancelled {
                    syncStatus()
                    statusFailed = true
                }
            }
            if statusRequest?.id == request.id { statusRequest = nil }
        }
        .alert("Couldn’t save your status", isPresented: $statusFailed) {
            Button("OK", role: .cancel) {}
        }
    }

    private var statusEditor: some View {
        section("Status") {
            if model.details != nil {
                HStack(spacing: 5) {
                    ForEach(["🌴", "🏠", "🍽️", "💊", "😁"], id: \.self) { face in
                        Button { emoji = face } label: {
                            Text(face)
                                .frame(maxWidth: .infinity, minHeight: 36)
                                .background(WorkspaceColors.Auth.fieldFill, in: RoundedRectangle(cornerRadius: 8))
                                .overlay {
                                    if emoji == face {
                                        RoundedRectangle(cornerRadius: 8).strokeBorder(Color.accentColor)
                                    }
                                }
                        }
                        .buttonStyle(.plain)
                        .accessibilityAddTraits(emoji == face ? .isSelected : [])
                    }
                    Button("Choose emoji") { showEmoji = true }
                        .font(WorkspaceType.caption)
                        .frame(maxWidth: .infinity)
                        .padding(.horizontal, 4)
                }
                HStack(spacing: 6) {
                    TextField("Status…", text: $statusText)
                        .font(WorkspaceType.body)
                        .padding(9)
                        .background(WorkspaceColors.Auth.fieldFill, in: RoundedRectangle(cornerRadius: 8))
                        .submitLabel(.done)
                        .onSubmit(saveStatus)
                    Button {
                        statusText = ""
                        emoji = ""
                        saveStatus()
                    } label: {
                        Image(systemName: "xmark")
                            .frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Clear status")
                    Button(action: saveStatus) {
                        Image(systemName: "checkmark")
                            .frame(width: 32, height: 32)
                    }
                    .buttonStyle(.borderedProminent)
                    .accessibilityLabel("Save status")
                }
                Toggle("Mark me as away", isOn: $away)
                    .font(WorkspaceType.body)
                    .onChange(of: away) { _, changed in
                        if changed != (model.details?.presence == .idle) { saveStatus() }
                    }
            } else if model.loadingFailed {
                Button("Try again") { Task { await model.load() } }
            } else {
                ProgressView()
            }
        }
        .disabled(statusRequest != nil)
        .sheet(isPresented: $showEmoji) {
            NavigationStack {
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 44))]) {
                        ForEach(mobileReactionCatalog().filter { !$0.glyph.isEmpty }, id: \.id) { item in
                            Button {
                                emoji = item.glyph
                                showEmoji = false
                            } label: {
                                Text(item.glyph).font(.title2).frame(width: 44, height: 44)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding()
                }
                .workspaceNavigationTitle("Choose emoji")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { Button("Cancel") { showEmoji = false } }
            }
        }
    }

    private func syncStatus() {
        statusText = model.details?.statusText ?? ""
        emoji = model.details?.statusEmoji ?? ""
        away = model.details?.presence == .idle
    }

    private func saveStatus() {
        guard statusRequest == nil else { return }
        statusRequest = StatusRequest(text: statusText, emoji: emoji, away: away)
    }

    private func section<Content: View>(_ title: LocalizedStringKey, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title)
                .textCase(.uppercase)
                .font(WorkspaceType.caption)
                .foregroundStyle(WorkspaceColors.secondaryText)
                .accessibilityAddTraits(.isHeader)
                .padding(.bottom, 4)
            content()
        }
    }

    private func row(
        _ title: LocalizedStringKey,
        icon: String,
        subtitle: String? = nil,
        localizedSubtitle: LocalizedStringKey? = nil,
        indicator: String = "chevron.right"
    ) -> some View {
        HStack(spacing: 12) {
            Image(systemName: icon)
                .frame(width: 26)
                .foregroundStyle(WorkspaceColors.secondaryText)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(WorkspaceType.body).foregroundStyle(WorkspaceColors.primaryText)
                if let subtitle {
                    Text(verbatim: subtitle).font(WorkspaceType.caption).foregroundStyle(WorkspaceColors.secondaryText)
                }
                if let localizedSubtitle {
                    Text(localizedSubtitle).font(WorkspaceType.caption).foregroundStyle(WorkspaceColors.secondaryText)
                }
            }
            Spacer()
            Image(systemName: indicator)
                .font(.caption)
                .foregroundStyle(WorkspaceColors.secondaryText)
                .accessibilityHidden(true)
        }
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

/// Показывает имя и подтверждённое присутствие в профиле и личной информации.
private struct WorkspaceProfileHeader: View {
    let model: WorkspaceProfileModel
    let fallback: String

    var body: some View {
        HStack(spacing: 16) {
            WorkspaceProfileAvatar(image: model.avatar, size: 64)
            VStack(alignment: .leading, spacing: 3) {
                Text(model.details?.displayName ?? fallback).font(WorkspaceType.organization)
                if let details = model.details {
                    let status = [details.statusEmoji, details.statusText].compactMap { $0 }.joined(separator: " ")
                    if !status.isEmpty {
                        Text(status).font(WorkspaceType.caption).foregroundStyle(WorkspaceColors.secondaryText)
                    }
                    if let presence = details.presence {
                        Text(presenceTitle(presence))
                            .font(WorkspaceType.caption)
                            .foregroundStyle(presence == .active ? Color.green : WorkspaceColors.secondaryText)
                    }
                }
            }
            Spacer()
        }
        .padding(.horizontal, 16)
        .accessibilityElement(children: .combine)
    }

    private func presenceTitle(_ presence: MobileProfilePresence) -> LocalizedStringKey {
        switch presence {
        case .active: "Online"
        case .idle: "Away"
        case .offline: "Offline"
        case .doNotDisturb: "Do not disturb"
        }
    }
}

/// Личная карточка с системным выбором фотографии и редактированием полей IAM.
private struct WorkspacePersonalProfileScreen: View {
    let scope: WorkspaceSignedInScope
    let model: WorkspaceProfileModel

    @State private var identity: MobileOwnIdentity?
    @State private var loaded = false
    @State private var photo: PhotosPickerItem?
    @State private var photoTask: PhotoRequest?
    @State private var confirmReset = false
    @State private var failed = false
    @State private var editing = false

    private struct PhotoRequest: Identifiable {
        let id = UUID()
        let item: PhotosPickerItem?
    }

    var body: some View {
        Form {
            Section {
                WorkspaceProfileHeader(model: model, fallback: scope.projectName)
                PhotosPicker(selection: $photo, matching: .images) {
                    Label("Change profile photo", systemImage: "photo")
                }
                if model.details?.hasAvatar == true {
                    Button("Remove profile photo", role: .destructive) { confirmReset = true }
                }
                if let url = model.details?.shareUrl.flatMap(URL.init(string:)) {
                    ShareLink(item: url) { Label("Share profile", systemImage: "square.and.arrow.up") }
                }
            }
            .disabled(photoTask != nil)
            Section {
                LabeledContent("User ID", value: scope.id.owner.userID)
                    .textSelection(.enabled)
                if let identity {
                    LabeledContent("Username", value: identity.username)
                    LabeledContent("Email", value: identity.email ?? model.details?.email ?? "—")
                        .textSelection(.enabled)
                    LabeledContent("Phone", value: identity.phone ?? "—")
                    if let description = identity.description, !description.isEmpty {
                        LabeledContent("About me", value: description)
                    }
                    Button("Edit personal information") { editing = true }
                } else if loaded {
                    Button("Try again") { Task { await load() } }
                } else {
                    ProgressView()
                }
                if let registered = model.details?.createdAt {
                    let timestamp = ISO8601DateFormatter().date(from: registered)
                    LabeledContent("Registered", value: timestamp?.formatted(Date.FormatStyle(date: .abbreviated, time: .omitted, locale: WorkspaceLocalization.shared.locale)) ?? registered)
                }
            }
        }
        .workspaceNavigationTitle("Personal information")
        .navigationBarTitleDisplayMode(.inline)
        .task { if identity == nil { await load() } }
        .sheet(isPresented: $editing) {
            if let identity, let source = model.source {
                WorkspaceIdentityEditor(identity: identity, save: source.saveIdentity) { saved in
                    self.identity = saved
                    Task { await model.refreshAfterIdentityEdit(saved) }
                }
            }
        }
        .confirmationDialog("Remove profile photo?", isPresented: $confirmReset, titleVisibility: .visible) {
            Button("Remove profile photo", role: .destructive) { photoTask = PhotoRequest(item: nil) }
        }
        .onChange(of: photo) { _, item in
            if let item { photoTask = PhotoRequest(item: item) }
        }
        .task(id: photoTask?.id) {
            guard let request = photoTask else { return }
            do {
                var bytes: Data?
                if let item = request.item {
                    guard let data = try await item.loadTransferable(type: Data.self),
                          let image = UIImage(data: data), let jpeg = image.jpegData(compressionQuality: 0.85) else {
                        throw MobileDirectChatError.Rejected
                    }
                    bytes = jpeg
                }
                try Task.checkCancellation()
                try await model.saveAvatar(bytes)
            } catch {
                if !Task.isCancelled { failed = true }
            }
            if photoTask?.id == request.id {
                photoTask = nil
                photo = nil
            }
        }
        .alert("Couldn’t change your profile photo", isPresented: $failed) {
            Button("OK", role: .cancel) {}
        }
    }

    private func load() async {
        guard let source = model.source else { return }
        let result = try? await source.identity()
        guard !Task.isCancelled else { return }
        identity = result
        loaded = true
    }
}

private struct WorkspaceIdentityEditor: View {
    @Environment(\.dismiss) private var dismiss
    let identity: MobileOwnIdentity
    let save: (MobileOwnIdentity, MobileOwnIdentity) async throws -> MobileOwnIdentity
    let didSave: (MobileOwnIdentity) -> Void

    @State private var fields: MobileOwnIdentity
    @State private var request: UUID?
    @State private var failed = false

    init(
        identity: MobileOwnIdentity,
        save: @escaping (MobileOwnIdentity, MobileOwnIdentity) async throws -> MobileOwnIdentity,
        didSave: @escaping (MobileOwnIdentity) -> Void
    ) {
        self.identity = identity
        self.save = save
        self.didSave = didSave
        _fields = State(initialValue: identity)
    }

    var body: some View {
        NavigationStack {
            Form {
                TextField("First name", text: field(\.firstName))
                    .textContentType(.givenName)
                TextField("Last name", text: field(\.lastName))
                    .textContentType(.familyName)
                TextField("Phone", text: field(\.phone))
                    .textContentType(.telephoneNumber)
                    .keyboardType(.phonePad)
                TextField("About me", text: field(\.description), axis: .vertical)
            }
            .disabled(request != nil)
            .workspaceNavigationTitle("Edit personal information")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(request != nil)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { request = UUID() }.disabled(request != nil)
                }
            }
        }
        .interactiveDismissDisabled(request != nil)
        .task(id: request) {
            guard request != nil else { return }
            do {
                let saved = try await save(identity, fields)
                try Task.checkCancellation()
                didSave(saved)
                dismiss()
            } catch {
                if !Task.isCancelled { failed = true }
            }
            request = nil
        }
        .alert("Couldn’t save your personal information", isPresented: $failed) {
            Button("OK", role: .cancel) {}
        }
    }

    private func field(_ key: WritableKeyPath<MobileOwnIdentity, String?>) -> Binding<String> {
        Binding(get: { fields[keyPath: key] ?? "" }, set: { fields[keyPath: key] = $0 })
    }
}
