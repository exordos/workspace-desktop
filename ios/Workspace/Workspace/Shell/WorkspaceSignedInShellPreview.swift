#if DEBUG
import SwiftUI
import UIKit

/// Хранит изменения демонстрационного профиля без обращения к серверу.
private actor WorkspacePreviewProfile {
    private var profile = MobileOwnProfile(
        displayName: "Алексей Морозов", email: "alexey@example.com", presence: .active,
        statusText: "На связи", statusEmoji: "😁", createdAt: "2024-03-15T10:00:00Z",
        hasAvatar: true, shareUrl: nil
    )
    private var identity = MobileOwnIdentity(
        username: "alexey", firstName: "Алексей", lastName: "Морозов",
        email: "alexey@example.com", phone: "+79991234567", description: "Дизайнер продукта"
    )
    private var photo: Data?

    /// Принимает картинку, созданную для локального примера.
    init(photo: Data?) { self.photo = photo }

    /// Возвращает текущие данные карточки.
    func currentProfile() -> MobileOwnProfile { profile }

    /// Возвращает текущую фотографию.
    func currentPhoto() -> Data? { photo }

    /// Возвращает поля редактора.
    func currentIdentity() -> MobileOwnIdentity { identity }

    /// Сохраняет статус в памяти.
    func saveStatus(_ text: String, _ emoji: String, _ presence: MobileProfilePresence?) -> MobileOwnProfile {
        profile.statusText = text
        profile.statusEmoji = emoji
        profile.presence = presence
        return profile
    }

    /// Меняет присутствие без изменения статуса.
    func saveAway(_ away: Bool) -> MobileOwnProfile {
        profile.presence = away ? .idle : .active
        return profile
    }

    /// Сохраняет изменённые поля личной карточки.
    func saveIdentity(_ fields: MobileOwnIdentity) -> MobileOwnIdentity {
        identity = fields
        profile.displayName = [fields.firstName, fields.lastName].compactMap { $0 }.joined(separator: " ")
        return identity
    }

    /// Меняет фотографию в памяти.
    func savePhoto(_ data: Data?) -> MobileOwnProfile {
        photo = data
        profile.hasAvatar = data != nil
        return profile
    }
}

/// Две сессии из памяти позволяют проверить переключение и сброс маршрута.
struct WorkspaceSignedInShellPreview: View {
    @State private var profile = Self.makeProfile()
    @State private var preferences = WorkspaceProfilePreferences(accountID: "preview")
    private enum Project: String, CaseIterable {
        case a = "Project A"
        case b = "Project B"
    }

    private struct Conversation: Hashable {
        let title: String
    }

    @State private var project = Project.a

    /// Имитирует смену активной сессии без запуска профиля и обращения к серверу.
    var body: some View {
        VStack(spacing: 0) {
            Picker("Preview scope", selection: $project) {
                ForEach(Project.allCases, id: \.self) { project in
                    Text(project.rawValue).tag(project)
                }
            }
            .pickerStyle(.segmented)
            .padding()

            WorkspaceSignedInShell(scope: scope, sections: [.messenger, .mail, .calendar, .profile], avatar: profile.avatar, initialSection: .profile) { section in
                switch section {
                case .profile:
                    WorkspaceOwnProfileScreen(scope: scope, model: profile)
                case .messenger:
                    List {
                        let conversation = Conversation(title: "Conversation · \(project.rawValue)")
                        NavigationLink(conversation.title, value: conversation)
                    }
                    .workspaceNavigationTitle("Messenger")
                    .navigationDestination(for: Conversation.self) { conversation in
                        Text(conversation.title)
                            .workspaceNavigationTitle("Conversation")
                    }
                case .calendar, .mail:
                    EmptyView()
                }
            }
        }
        .environment(\.workspaceProfilePreferences, preferences)
        .environment(\.workspaceCompactChatRows, preferences.compact)
        .task(id: project) {
            profile = Self.makeProfile()
            await profile.load()
            await profile.loadAvatar()
        }
    }

    /// Создаёт источник с картинкой и данными для ручной проверки.
    @MainActor private static func makeProfile() -> WorkspaceProfileModel {
        let image = UIGraphicsImageRenderer(size: CGSize(width: 128, height: 128)).image { context in
            UIColor.systemIndigo.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 128, height: 128))
            let text = "АМ" as NSString
            text.draw(at: CGPoint(x: 24, y: 36), withAttributes: [
                .font: UIFont.boldSystemFont(ofSize: 48), .foregroundColor: UIColor.white
            ])
        }
        let fixture = WorkspacePreviewProfile(photo: image.jpegData(compressionQuality: 0.9))
        return WorkspaceProfileModel(source: WorkspaceOwnProfileSource(
            profile: { await fixture.currentProfile() },
            avatar: { await fixture.currentPhoto() },
            identity: { await fixture.currentIdentity() },
            saveStatus: { await fixture.saveStatus($0, $1, $2) },
            saveAway: { await fixture.saveAway($0) },
            saveIdentity: { _, fields in await fixture.saveIdentity(fields) },
            saveAvatar: { await fixture.savePhoto($0) }
        ))
    }

    /// Разные аккаунты, организации, проекты и поколения заданы намеренно.
    private var scope: WorkspaceSignedInScope {
        WorkspaceSignedInScope(
            context: OwnerContext(
                accountId: "account-\(project.rawValue)",
                organizationId: "org-\(project.rawValue)",
                server: "https://workspace.example",
                projectId: project.rawValue,
                userId: "fixture-user"
            ),
            generation: project == .a ? 1 : 2,
            projectName: project.rawValue
        )
    }
}

#Preview("Signed-in shell") {
    WorkspaceSignedInShellPreview()
}

#Preview("Signed-in shell · Dark") {
    WorkspaceSignedInShellPreview()
        .preferredColorScheme(.dark)
}
#endif
