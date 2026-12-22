import SwiftUI

/// Карточки используют один вход для чтения и сохранения.
struct WorkspaceProfileSource: Sendable {
    let scope: WorkspaceSignedInScope.ID
    let load: @Sendable (String?) async throws -> MobileContactProfile
    let personal: @Sendable () async throws -> MobilePersonalProfile
    let save: @Sendable (MobilePersonalProfile, MobilePersonalProfile) async throws -> MobilePersonalProfile

    static func live(auth: MobileAuth, owner: OwnerContext, scope: WorkspaceSignedInScope.ID) -> Self {
        Self(scope: scope, load: { streamID in
            if let streamID {
                return try await auth.mobileContactProfile(owner: owner, generation: scope.generation, streamId: streamID)
            }
            return try await auth.mobileOwnProfile(owner: owner, generation: scope.generation)
        }, personal: {
            try await auth.mobilePersonalProfile(owner: owner, generation: scope.generation)
        }, save: {
            try await auth.saveMobilePersonalProfile(owner: owner, generation: scope.generation, baseline: $0, fields: $1)
        })
    }
}

extension EnvironmentValues {
    @Entry var workspaceProfileSource: WorkspaceProfileSource? = nil
}

/// Публичная карточка из лички или собственная карточка с редактором.
struct WorkspaceProfileScreen: View {
    let source: WorkspaceProfileSource
    let streamID: String?
    var onMessage: (() -> Void)? = nil

    @State private var profile: MobileContactProfile?
    @State private var personal: MobilePersonalProfile?
    @State private var attempt = UUID()
    @State private var failed = false
    @State private var editing = false

    var body: some View {
        Group {
            if let profile {
                card(profile)
            } else if failed {
                WorkspaceScreenStatus(state: .error(
                    title: workspaceLocalized("Couldn’t load the profile"), message: nil,
                    retryTitle: workspaceLocalized("Try again"), retry: { attempt = UUID() }
                ))
            } else {
                WorkspaceScreenStatus(state: .loading(title: workspaceLocalized("Loading profile")))
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .navigationTitle(streamID == nil ? "My profile" : "Profile")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if streamID == nil, profile != nil {
                ToolbarItem(placement: .primaryAction) {
                    Button { editing = true } label: { Label("Edit profile", systemImage: "square.and.pencil") }
                }
            }
        }
        .sheet(isPresented: $editing) {
            WorkspaceProfileEditor(source: source) { updated in
                personal = updated
                attempt = UUID()
            }
        }
        .task(id: attempt) {
            failed = false
            do {
                let value = try await source.load(streamID)
                guard !Task.isCancelled else { return }
                profile = value
            } catch {
                if !Task.isCancelled && profile == nil { failed = true }
            }
            if streamID == nil, let value = try? await source.personal(), !Task.isCancelled {
                personal = value
            }
        }
    }

    /// Размещает аватар, имя и доступные поля в порядке карточки Workspace.
    private func card(_ profile: MobileContactProfile) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack(spacing: 16) {
                    WorkspaceCatalogAvatar(title: profile.name, userID: profile.id)
                        .frame(width: 64, height: 64)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: profile.name).font(.title2.weight(.semibold))
                        if let status = profile.status {
                            Text(verbatim: status).foregroundStyle(WorkspaceColors.secondaryText)
                        }
                        if profile.online && streamID != nil {
                            Text("Online").foregroundStyle(.green).font(.caption)
                        }
                    }
                }
                if let onMessage {
                    Button(action: onMessage) {
                        Label("Message", systemImage: "bubble.left")
                            .frame(maxWidth: .infinity, minHeight: 44)
                    }
                    .buttonStyle(.bordered)
                }
                detail("User ID", icon: "at", value: profile.id)
                if let email = profile.email { detail("Email", icon: "envelope", value: email) }
                if let phone = personal?.phone, !phone.isEmpty { detail("Phone", icon: "phone", value: phone) }
                if let description = personal?.description, !description.isEmpty {
                    detail("About me", icon: "person.text.rectangle", value: description)
                }
                if let created = profile.createdAt, streamID != nil, let date = workspaceMessengerDate(created) {
                    detail("Joined", icon: "calendar", value: date.formatted(Date.FormatStyle(date: .abbreviated, time: .omitted, locale: WorkspaceLocalization.shared.locale)))
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(20)
        }
    }

    /// Показывает одну подтверждённую строку карточки.
    private func detail(_ name: LocalizedStringKey, icon: String, value: String) -> some View {
        Label {
            VStack(alignment: .leading, spacing: 2) {
                Text(name).font(.caption).foregroundStyle(WorkspaceColors.secondaryText)
                Text(verbatim: value).textSelection(.enabled)
            }
        } icon: {
            Image(systemName: icon).foregroundStyle(WorkspaceColors.secondaryText).frame(width: 24)
        }
        .accessibilityElement(children: .combine)
    }
}

/// Отдельная форма сохраняет изменённые пользователем поля через IAM.
private struct WorkspaceProfileEditor: View {
    @Environment(\.dismiss) private var dismiss
    let source: WorkspaceProfileSource
    let onSave: (MobilePersonalProfile) -> Void

    @State private var baseline: MobilePersonalProfile?
    @State private var fields = MobilePersonalProfile(firstName: "", lastName: "", phone: "", description: "")
    @State private var failed = false
    @State private var attempt = UUID()
    @State private var submission: UUID?

    var body: some View {
        NavigationStack {
            Group {
                if baseline != nil {
                    Form {
                        TextField("First name", text: $fields.firstName)
                        TextField("Last name", text: $fields.lastName)
                        TextField("Phone", text: $fields.phone).keyboardType(.phonePad)
                        TextField("About me", text: $fields.description, axis: .vertical)
                        if failed { Text("Couldn’t save the profile").foregroundStyle(WorkspaceColors.error) }
                    }
                    .disabled(submission != nil)
                } else if failed {
                    WorkspaceScreenStatus(state: .error(
                        title: workspaceLocalized("Couldn’t load the profile"), message: nil,
                        retryTitle: workspaceLocalized("Try again"), retry: { attempt = UUID() }
                    ))
                } else {
                    ProgressView()
                }
            }
            .workspaceNavigationTitle("Edit profile")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(submission != nil)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { submission = UUID() }.disabled(baseline == nil || submission != nil)
                }
            }
        }
        .interactiveDismissDisabled(submission != nil)
        .task(id: attempt) {
            failed = false
            do {
                let value = try await source.personal()
                guard !Task.isCancelled else { return }
                baseline = value
                fields = value
            } catch {
                if !Task.isCancelled { failed = true }
            }
        }
        .task(id: submission) {
            guard submission != nil, let baseline else { return }
            failed = false
            do {
                let updated = try await source.save(baseline, fields)
                guard !Task.isCancelled else { return }
                onSave(updated)
                dismiss()
            } catch {
                guard !Task.isCancelled else { return }
                failed = true
                submission = nil
            }
        }
    }
}
