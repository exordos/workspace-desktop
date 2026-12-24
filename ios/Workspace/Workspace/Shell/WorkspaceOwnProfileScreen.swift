import Observation
import PhotosUI
import SwiftUI

/// Действия профиля используют тот же вход, что и открытая вкладка.
struct WorkspaceOwnProfileSource {
    let profile: () async throws -> MobileOwnProfile
    let avatar: () async throws -> Data?
    let identity: () async throws -> MobileOwnIdentity
    let saveStatus: (String, String, MobileProfilePresence?) async throws -> MobileOwnProfile
    let saveAway: (Bool) async throws -> MobileOwnProfile
    let saveIdentity: (MobileOwnIdentity, MobileOwnIdentity) async throws -> MobileOwnIdentity
    let saveAvatar: (Data?) async throws -> MobileOwnProfile

    static func live(auth: MobileAuth, owner: OwnerContext, generation: UInt64) -> Self {
        Self(
            profile: { try await auth.loadOwnProfile(owner: owner, generation: generation) },
            avatar: { try await auth.loadOwnAvatar(owner: owner, generation: generation) },
            identity: { try await auth.loadOwnIdentity(owner: owner, generation: generation) },
            saveStatus: { text, emoji, presence in
                try await auth.setOwnStatus(owner: owner, generation: generation, text: text, emoji: emoji, presence: presence)
            },
            saveAway: { away in
                try await auth.setOwnAway(owner: owner, generation: generation, away: away)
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
    private(set) var pendingAway: Bool?
    private(set) var awayFailed = false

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

    func saveStatus(text: String, emoji: String) async throws {
        guard let source else { return }
        let profile = try await source.saveStatus(text, emoji, details?.presence)
        try Task.checkCancellation()
        applyStatus(profile)
    }

    /// Переключает присутствие без записи текста и сохраняет запрос при уходе с экрана.
    func setAway(_ away: Bool) {
        guard let source, pendingAway == nil else { return }
        pendingAway = away
        Task {
            do {
                let profile = try await source.saveAway(away)
                applyStatus(profile)
            } catch {
                awayFailed = true
            }
            pendingAway = nil
        }
    }

    /// Закрывает сообщение об ошибке переключения присутствия.
    func dismissAwayError() {
        awayFailed = false
    }

    /// Обновляет только поля подтверждённого статуса.
    private func applyStatus(_ profile: MobileOwnProfile) {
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

    @State private var editingStatus = false
    @State private var confirmClearCache = false
    @State private var confirmSignOut = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                WorkspaceProfileHeader(model: model, fallback: scope.projectName, showStatus: false)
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
        .sheet(isPresented: $editingStatus) {
            if let details = model.details {
                WorkspaceStatusSheet(model: model, details: details)
            }
        }
        .alert("Couldn’t save your status", isPresented: Binding(
            get: { model.awayFailed },
            set: { if !$0 { model.dismissAwayError() } }
        )) {
            Button("OK", role: .cancel) {}
        }
    }

    /// Показывает подтверждённый статус и отдельное переключение присутствия.
    private var statusEditor: some View {
        section("Status") {
            if let details = model.details {
                Button { editingStatus = true } label: {
                    HStack(spacing: 12) {
                        if let emoji = details.statusEmoji, !emoji.isEmpty {
                            Text(verbatim: emoji)
                        } else {
                            Image(systemName: "face.smiling")
                                .foregroundStyle(WorkspaceColors.secondaryText)
                        }
                        if let text = details.statusText, !text.isEmpty {
                            Text(verbatim: text).foregroundStyle(WorkspaceColors.primaryText)
                        } else if let emoji = details.statusEmoji, !emoji.isEmpty {
                            Text("Status").foregroundStyle(WorkspaceColors.secondaryText)
                        } else {
                            Text("Set status").foregroundStyle(WorkspaceColors.secondaryText)
                        }
                        Spacer()
                        Image(systemName: "chevron.right")
                            .font(.caption)
                            .foregroundStyle(WorkspaceColors.secondaryText)
                            .accessibilityHidden(true)
                    }
                    .padding(.horizontal, 12)
                    .frame(minHeight: 44)
                    .background(WorkspaceColors.Auth.fieldFill, in: RoundedRectangle(cornerRadius: 10))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                Toggle("Mark me as away", isOn: Binding(
                    get: { model.pendingAway ?? (details.presence == .idle) },
                    set: { model.setAway($0) }
                ))
                .font(WorkspaceType.body)
            } else if model.loadingFailed {
                Button("Try again") { Task { await model.load() } }
            } else {
                ProgressView()
            }
        }
        .disabled(model.pendingAway != nil)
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

/// Редактирует локальный черновик статуса до явного сохранения.
private struct WorkspaceStatusSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    let model: WorkspaceProfileModel
    private let initialText: String
    private let initialEmoji: String
    @State private var text: String
    @State private var emoji: String
    @State private var showEmoji = false
    @State private var submission: UUID?
    @State private var failed = false

    /// Начинает редактирование с подтверждённых полей профиля.
    init(model: WorkspaceProfileModel, details: MobileOwnProfile) {
        self.model = model
        let text = details.statusText ?? ""
        let emoji = details.statusEmoji ?? ""
        initialText = text
        initialEmoji = emoji
        _text = State(initialValue: text)
        _emoji = State(initialValue: emoji)
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    HStack(spacing: 10) {
                        Button { showEmoji = true } label: {
                            HStack(spacing: 4) {
                                Text(verbatim: emoji.isEmpty ? "🙂" : emoji).font(.title2)
                                Image(systemName: "chevron.down").font(.caption2)
                            }
                            .frame(minWidth: 56, minHeight: 44)
                        }
                        .accessibilityLabel("Choose emoji")
                        Divider().frame(height: 28)
                        TextField("Status…", text: $text)
                    }
                    .padding(8)
                    .background(WorkspaceColors.Auth.fieldFill, in: RoundedRectangle(cornerRadius: 12))
                    HStack(spacing: 8) {
                        ForEach(["🌴", "🏠", "🍽️", "💊", "😁"], id: \.self) { face in
                            Button { emoji = face } label: {
                                Text(face)
                                    .frame(maxWidth: .infinity, minHeight: 44)
                                    .background(WorkspaceColors.Auth.fieldFill, in: RoundedRectangle(cornerRadius: 8))
                                    .overlay {
                                        if emoji == face { RoundedRectangle(cornerRadius: 8).strokeBorder(Color.accentColor) }
                                    }
                            }
                            .buttonStyle(.plain)
                            .accessibilityAddTraits(emoji == face ? .isSelected : [])
                        }
                    }
                    Divider()
                    Button {
                        text = ""
                        emoji = ""
                    } label: {
                        Text("Clear status").frame(maxWidth: .infinity, minHeight: 44)
                    }
                    .foregroundStyle(WorkspaceColors.secondaryText)
                    if failed {
                        Text("Couldn’t save your status").foregroundStyle(WorkspaceColors.error)
                    }
                }
                .padding(20)
            }
            .disabled(submission != nil)
            .workspaceNavigationTitle("Status")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(submission != nil)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { submission = UUID() }
                        .disabled(submission != nil || (text == initialText && emoji == initialEmoji))
                }
            }
        }
        .presentationDetents(dynamicTypeSize.isAccessibilitySize ? [.large] : [.fraction(0.42), .large])
        .interactiveDismissDisabled(submission != nil)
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
        .task(id: submission) {
            guard submission != nil else { return }
            failed = false
            do {
                try await model.saveStatus(text: text, emoji: emoji)
                try Task.checkCancellation()
                dismiss()
            } catch {
                if !Task.isCancelled {
                    failed = true
                    submission = nil
                }
            }
        }
    }
}

/// Показывает имя и подтверждённое присутствие в профиле и личной информации.
private struct WorkspaceProfileHeader: View {
    let model: WorkspaceProfileModel
    let fallback: String
    var showStatus = true

    var body: some View {
        HStack(spacing: 16) {
            WorkspaceProfileAvatar(image: model.avatar, size: 64)
            VStack(alignment: .leading, spacing: 3) {
                Text(model.details?.displayName ?? fallback).font(WorkspaceType.organization)
                if let details = model.details {
                    let status = [details.statusEmoji, details.statusText].compactMap { $0 }.joined(separator: " ")
                    if showStatus, !status.isEmpty {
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
