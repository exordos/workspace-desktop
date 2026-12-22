import Observation
import SwiftUI

/// Предпочтения интерфейса хранятся отдельно для каждого аккаунта.
@MainActor @Observable
final class WorkspaceProfilePreferences {
    private let prefix: String
    private let defaults: UserDefaults

    var language: String { didSet {
        defaults.set(language, forKey: prefix + "language")
        WorkspaceLocalization.shared.setLanguage(language)
    } }
    var theme: String { didSet { defaults.set(theme, forKey: prefix + "theme") } }
    var palette: String { didSet { defaults.set(palette, forKey: prefix + "palette") } }
    var unreadFirst: Bool { didSet { defaults.set(unreadFirst, forKey: prefix + "unreadFirst") } }
    var verticalFolders: Bool { didSet { defaults.set(verticalFolders, forKey: prefix + "verticalFolders") } }
    var compact: Bool { didSet { defaults.set(compact, forKey: prefix + "compact") } }
    var idleHours: Int { didSet { defaults.set(idleHours, forKey: prefix + "idleHours") } }

    init(accountID: String, defaults: UserDefaults = .standard) {
        let prefix = "workspace.user.\(accountID)."
        self.prefix = prefix
        self.defaults = defaults
        let savedLanguage = defaults.string(forKey: prefix + "language") ?? ""
        language = savedLanguage
        WorkspaceLocalization.shared.setLanguage(savedLanguage)
        theme = defaults.string(forKey: prefix + "theme") ?? ""
        palette = defaults.string(forKey: prefix + "palette") ?? ""
        unreadFirst = defaults.bool(forKey: prefix + "unreadFirst")
        verticalFolders = defaults.bool(forKey: prefix + "verticalFolders")
        compact = defaults.bool(forKey: prefix + "compact")
        idleHours = defaults.integer(forKey: prefix + "idleHours")
    }

    var colorScheme: ColorScheme? {
        switch theme {
        case "light": .light
        case "dark": .dark
        default: nil
        }
    }

    var accent: Color? {
        switch palette {
        case "orange": Color(red: 1, green: 0.52, blue: 0.22)
        case "blue": Color(red: 0.31, green: 0.43, blue: 0.94)
        case "mist": Color(red: 0.40, green: 0.56, blue: 0.84)
        case "emerald": Color(red: 0.12, green: 0.60, blue: 0.37)
        default: nil
        }
    }


}

/// Учитывает время вне приложения отдельно для каждого сохранённого аккаунта.
struct WorkspaceAccountInactivity {
    var defaults: UserDefaults = .standard

    /// Запоминает начало фона, сохраняя уже истёкший срок.
    func enterBackground(accounts: [String], now: Date) {
        for account in accounts {
            let key = prefix(account) + "backgroundSince"
            if defaults.object(forKey: key) == nil {
                defaults.set(now, forKey: key)
            }
        }
    }

    /// Проверяет срок аккаунта по его собственной настройке.
    func isExpired(_ account: String, now: Date) -> Bool {
        let key = prefix(account)
        guard let since = defaults.object(forKey: key + "backgroundSince") as? Date else { return false }
        let hours = defaults.integer(forKey: key + "idleHours")
        return hours > 0 && now.timeIntervalSince(since) >= Double(hours) * 3_600
    }

    /// Выбирает первый просроченный активный вход для выхода.
    func expiredSession(in sessions: [SessionSnapshot], now: Date) -> SessionSnapshot? {
        sessions.first {
            ($0.status == .active || $0.status == .temporarilyUnavailable) && isExpired($0.owner.accountId, now: now)
        }
    }

    /// Завершает отсчёт для вернувшихся вовремя аккаунтов.
    func enterForeground(accounts: [String], now: Date) {
        for account in accounts where !isExpired(account, now: now) {
            defaults.removeObject(forKey: prefix(account) + "backgroundSince")
        }
    }

    /// Удаляет отметку после выхода из аккаунта.
    func remove(_ account: String) {
        defaults.removeObject(forKey: prefix(account) + "backgroundSince")
    }

    /// Возвращает общий префикс настроек аккаунта.
    private func prefix(_ account: String) -> String { "workspace.user.\(account)." }
}

extension EnvironmentValues {
    @Entry var workspaceProfilePreferences: WorkspaceProfilePreferences? = nil
    @Entry var workspaceCompactChatRows = false
}

/// Общие настройки, применяемые к текущей оболочке.
struct WorkspaceProfileSettingsScreen: View {
    @Environment(\.workspaceProfilePreferences) private var preferences

    var body: some View {
        Group {
            if let preferences {
                @Bindable var values = preferences
                Form {
                    Picker("Language", selection: $values.language) {
                        Text("System").tag("")
                        Text(verbatim: "Русский").tag("ru")
                        Text(verbatim: "English").tag("en")
                    }
                    Section {
                        Picker("Auto sign-out", selection: $values.idleHours) {
                            Text("Never").tag(0)
                            Text("6 hours").tag(6)
                            Text("12 hours").tag(12)
                            Text("24 hours").tag(24)
                            Text("3 days").tag(72)
                            Text("7 days").tag(168)
                        }
                    } footer: {
                        Text("Time spent outside the app")
                    }
                }
            }
        }
        .workspaceNavigationTitle("Settings")
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// Настройки темы и способа просмотра списка Messenger.
struct WorkspaceProfileAppearanceScreen: View {
    var folders: WorkspaceFolderChannelModel?
    let scopeID: WorkspaceSignedInScope.ID

    @Environment(\.workspaceProfilePreferences) private var preferences

    var body: some View {
        Group {
            if let preferences {
                @Bindable var values = preferences
                Form {
                    Section("Theme") {
                        Picker("Theme", selection: $values.theme) {
                            Label("Light", systemImage: "sun.max").tag("light")
                            Label("Dark", systemImage: "moon").tag("dark")
                            Label("System", systemImage: "display").tag("")
                        }
                        .pickerStyle(.segmented)
                        Picker("Accent color", selection: $values.palette) {
                            Text("Default").tag("")
                            Text(verbatim: "Orange warm").tag("orange")
                            Text(verbatim: "Blue cold").tag("blue")
                            Text(verbatim: "Blue mist").tag("mist")
                            Text(verbatim: "Emerald chat").tag("emerald")
                        }
                    }
                    Picker("Channel and topic order", selection: $values.unreadFirst) {
                        Text("Latest message").tag(false)
                        Text("Unread first").tag(true)
                    }
                    Picker("Folder layout", selection: $values.verticalFolders) {
                        Text("Horizontal tabs").tag(false)
                        Text("Vertical list").tag(true)
                    }
                    if let folders {
                        NavigationLink("My folders") {
                            WorkspaceProfileFoldersScreen(model: folders, scopeID: scopeID)
                        }
                    }
                    Picker("Chat list density", selection: $values.compact) {
                        Text("Standard").tag(false)
                        Text("Compact").tag(true)
                    }
                }
            }
        }
        .workspaceNavigationTitle("Appearance")
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// Показывает версию запущенной сборки и системные сведения для диагностики.
struct WorkspaceProfileAboutScreen: View {
    static var version: String {
        Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "—"
    }

    static var build: String {
        Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "—"
    }

    static var diagnostics: String {
        "Workspace \(version) (\(build))\niOS \(UIDevice.current.systemVersion)"
    }

    var body: some View {
        Form {
            LabeledContent("App version", value: Self.version)
            LabeledContent("Build", value: Self.build)
            Section("Open-source licenses") {
                if let url = Bundle.main.url(forResource: "OFL", withExtension: "txt"),
                   let license = try? String(contentsOf: url, encoding: .utf8) {
                    NavigationLink("Inter") {
                        ScrollView {
                            Text(verbatim: license).font(.footnote).textSelection(.enabled).padding()
                        }
                        .navigationTitle(Text(verbatim: "Inter"))
                    }
                }
            }
        }
        .workspaceNavigationTitle("App version")
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// Открывает текущие папки и ту же форму создания, что и каталог Messenger.
private struct WorkspaceProfileFoldersScreen: View {
    let model: WorkspaceFolderChannelModel
    let scopeID: WorkspaceSignedInScope.ID
    @State private var editor: FolderEditor?
    @State private var pending: FolderEditor?
    @State private var failed: FolderEditor?
    @State private var deletion: UUID?
    @State private var confirmDelete = false
    @State private var deleteRequest: UUID?
    @State private var failedDelete: UUID?

    var body: some View {
        Form {
            Section("My folders") {
                ForEach(model.folders) { folder in
                    if model.canManageFolders, folder.isCustom, case let .folder(id) = folder.id {
                        Menu {
                            Button("Rename folder", systemImage: "pencil") {
                                editor = FolderEditor(id: id, title: folder.title, creating: false)
                            }
                            Button("Delete folder", systemImage: "trash", role: .destructive) {
                                deletion = id
                                confirmDelete = true
                            }
                        } label: {
                            LabeledContent(folder.title, value: String(folder.rows.count))
                        }
                        .disabled(pending != nil || deleteRequest != nil)
                    } else {
                        LabeledContent(folder.title, value: String(folder.rows.count))
                    }
                }
            }
            if model.canManageFolders {
                Button("Create folder", systemImage: "plus") {
                    editor = FolderEditor(id: UUID(), title: "", creating: true)
                }
                .disabled(pending != nil)
            }
        }
        .workspaceNavigationTitle("My folders")
        .navigationBarTitleDisplayMode(.inline)
        .sheet(item: $editor) { selection in
            WorkspaceFolderNameSheet(selection: selection) { title in
                editor = nil
                pending = selection.withTitle(title)
            }
        }
        .task(id: pending?.id) {
            guard let request = pending else { return }
            do {
                let action: MobileFolderCommand = request.creating
                    ? .create(id: request.id.uuidString, title: request.title)
                    : .rename(id: request.id.uuidString, title: request.title)
                try await model.execute(action, scopeID: scopeID)
            } catch {
                if !Task.isCancelled { failed = request }
            }
            pending = nil
        }
        .confirmationDialog("Delete folder?", isPresented: $confirmDelete, titleVisibility: .visible) {
            Button("Delete folder", role: .destructive) { deleteRequest = deletion }
        }
        .task(id: deleteRequest) {
            guard let id = deleteRequest else { return }
            do {
                try await model.execute(.delete(id: id.uuidString), scopeID: scopeID)
            } catch {
                if !Task.isCancelled { failedDelete = id }
            }
            deleteRequest = nil
        }
        .alert("Couldn’t change folder", isPresented: Binding(
            get: { failedDelete != nil },
            set: { if !$0 { failedDelete = nil } }
        ), presenting: failedDelete) { id in
            Button("Try again") { deleteRequest = id }
            Button("Cancel", role: .cancel) {}
        }
        .alert("Couldn’t change folder", isPresented: Binding(
            get: { failed != nil },
            set: { if !$0 { failed = nil } }
        ), presenting: failed) { request in
            Button("Edit") { editor = request }
            Button("Cancel", role: .cancel) {}
        }
    }
}
