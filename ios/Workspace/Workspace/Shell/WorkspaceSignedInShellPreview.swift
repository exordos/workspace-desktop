#if DEBUG
import SwiftUI

/// Две сессии из памяти позволяют проверить переключение и сброс маршрута.
struct WorkspaceSignedInShellPreview: View {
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

            WorkspaceSignedInShell(scope: scope, sections: [.project, .messenger]) { section in
                switch section {
                case .project:
                    WorkspaceProjectSummary(scope: scope)
                case .messenger:
                    List {
                        let conversation = Conversation(title: "Conversation · \(project.rawValue)")
                        NavigationLink(conversation.title, value: conversation)
                    }
                    .navigationTitle("Messenger")
                    .navigationDestination(for: Conversation.self) { conversation in
                        Text(conversation.title)
                            .navigationTitle("Conversation")
                    }
                case .calendar, .mail:
                    EmptyView()
                }
            }
        }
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
