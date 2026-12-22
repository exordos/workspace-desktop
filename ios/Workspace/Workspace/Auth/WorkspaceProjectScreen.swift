import SwiftUI

/// Выбор проекта после проверки учётных данных. Ход входа хранит координатор.
struct WorkspaceProjectScreen: View {
    let projects: [LoginProject]
    let state: WorkspaceAuthCoordinator.ProjectState
    let canGoBack: Bool
    let onSelect: (String) -> Void
    let onRetry: () -> Void
    let onBack: () -> Void

    /// Показывает доступные проекты и действия для текущего шага входа.
    var body: some View {
        ScrollViewReader { scroll in
            ScrollView {
                VStack(spacing: 40) {
                    introduction

                    VStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
                        if let status {
                            WorkspaceScreenStatus(state: status)
                                .id("project-status")
                        }

                        if !projects.isEmpty {
                            projectList
                        }

                        backButton
                    }
                }
                .frame(maxWidth: 440)
                .padding(.horizontal, WorkspaceMetrics.Auth.horizontalInset)
                .padding(.top, 32)
                .padding(.bottom, WorkspaceMetrics.Auth.horizontalInset)
                .frame(maxWidth: .infinity)
            }
            .onChange(of: state) { _, state in
                // При выборе в длинном списке сообщение может оказаться за краем экрана.
                if state != .ready {
                    scroll.scrollTo("project-status", anchor: .top)
                }
                if let statusTitle {
                    AccessibilityNotification.Announcement(statusTitle).post()
                }
            }
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .navigationTitle(Text("Sign in"))
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden()
    }

    /// Объясняет, что выбранный проект определяет рабочий контекст.
    private var introduction: some View {
        VStack(spacing: 4) {
            Text("Choose a project")
                .font(WorkspaceType.heading)
                .foregroundStyle(WorkspaceColors.primaryText)
                .accessibilityAddTraits(.isHeader)

            Text("Each project has its own messages and settings.")
                .font(WorkspaceType.body)
                .foregroundStyle(WorkspaceColors.secondaryText)
                .frame(maxWidth: 310)
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
    }

    /// Сохраняет список на экране при подтверждении и временной ошибке.
    private var projectList: some View {
        VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.formSpacing) {
            Text("Your projects")
                .font(WorkspaceType.heading)
                .foregroundStyle(WorkspaceColors.primaryText)
                .accessibilityAddTraits(.isHeader)

            LazyVStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
                ForEach(projects, id: \.id) { project in
                    let shortID = project.id.count > 8 ? "…" + project.id.suffix(8) : project.id

                    WorkspaceProjectRow(
                        title: project.name,
                        subtitle: workspaceLocalized("ID \(shortID)")
                    ) {
                        onSelect(project.id)
                    }
                }
            }
            .disabled(state == .committing)
        }
    }

    /// Возвращает к форме только тогда, когда координатор разрешает отмену.
    private var backButton: some View {
        Button(action: onBack) {
            Label("Back to sign in", systemImage: "arrow.backward")
                .font(WorkspaceType.label)
                .foregroundStyle(canGoBack ? WorkspaceColors.accent : WorkspaceColors.secondaryText)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                .padding(WorkspaceMetrics.Auth.controlPadding)
                .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Auth.controlMinHeight)
        }
        .buttonStyle(.bordered)
        .buttonBorderShape(.roundedRectangle(radius: WorkspaceMetrics.Auth.controlCornerRadius))
        .tint(WorkspaceColors.secondaryText)
        .disabled(!canGoBack)
    }

    /// Общий заголовок сообщения на экране и объявления VoiceOver.
    private var statusTitle: String? {
        switch state {
        case .ready:
            nil
        case .committing:
            workspaceLocalized("Signing in to the project")
        case .unavailable:
            workspaceLocalized("Couldn’t sign in to the project")
        case .expired:
            workspaceLocalized("Sign-in attempt expired")
        case .unknownProject:
            workspaceLocalized("This project is unavailable")
        case .restartRequired:
            workspaceLocalized("Couldn’t sign in to the project")
        }
    }

    /// У временного сбоя есть повтор, после истечения попытки нужен новый вход.
    private var status: WorkspaceScreenStatus.State? {
        guard let statusTitle else { return nil }

        switch state {
        case .ready:
            return nil
        case .committing:
            return .loading(title: statusTitle)
        case .unavailable:
            return .error(
                title: statusTitle,
                message: nil,
                retryTitle: workspaceLocalized("Try again"),
                retry: onRetry
            )
        case .unknownProject:
            return .empty(title: statusTitle, message: workspaceLocalized("Choose another project."))
        case .expired, .restartRequired:
            return .empty(
                title: statusTitle,
                message: workspaceLocalized("Go back and sign in again.")
            )
        }
    }
}

#if DEBUG
/// Примеры проекта и состояний входа для Preview без сети.
private struct WorkspaceProjectPreview: View {
    static let sampleProjects: [LoginProject] = [
        .init(id: "sample-20261212", name: "Design", organizationId: nil),
        .init(
            id: "sample-20261001",
            name: "Cross-functional workspace for design and accessibility research",
            organizationId: nil
        ),
    ]

    var projects = sampleProjects
    var state: WorkspaceAuthCoordinator.ProjectState = .ready

    var body: some View {
        NavigationStack {
            WorkspaceProjectScreen(
                projects: projects,
                state: state,
                canGoBack: state != .committing,
                onSelect: { _ in },
                onRetry: {},
                onBack: {}
            )
        }
    }
}

#Preview("Выбор проекта") {
    WorkspaceProjectPreview()
        .preferredColorScheme(.dark)
}

#Preview("Проект · подтверждение") {
    WorkspaceProjectPreview(state: .committing)
}

#Preview("Проект · повтор при сбое") {
    WorkspaceProjectPreview(state: .unavailable)
        .environment(\.dynamicTypeSize, .accessibility3)
}

#Preview("Проект · попытка истекла") {
    WorkspaceProjectPreview(projects: [], state: .expired)
}
#endif
