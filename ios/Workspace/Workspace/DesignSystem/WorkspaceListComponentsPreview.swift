#if DEBUG
import SwiftUI

/// Показывает строки на фиксированных данных и переходы при повторе запроса.
struct WorkspaceListComponentsPreview: View {
    private enum RetryPhase {
        case ready
        case loading
        case complete
    }

    @State private var selectedTitle: String?
    @State private var retryPhase = RetryPhase.ready

    var body: some View {
        ScrollView {
            VStack(spacing: WorkspaceMetrics.Chat.rowSpacing) {
                WorkspaceProjectRow(title: "Дизайн", subtitle: "Команда и компоненты") {
                    selectedTitle = "Дизайн"
                }
                WorkspaceProjectRow(
                    title: "Новый интерфейс для настройки рабочих уведомлений",
                    subtitle: "Мобильные приложения"
                ) {
                    selectedTitle = "Новый интерфейс для настройки рабочих уведомлений"
                }
                Button {
                    selectedTitle = "Команда Workspace"
                } label: {
                    WorkspaceChatRow(
                        title: "Команда Workspace",
                        preview: "Мария: Обновила макеты для списка проектов, можно проверить",
                        time: "12:45",
                        avatar: {
                            Circle()
                                .fill(WorkspaceColors.Chat.accent.opacity(0.25))
                                .overlay {
                                    Text("W")
                                        .font(WorkspaceType.label)
                                        .foregroundStyle(WorkspaceColors.primaryText)
                                }
                        }
                    )
                }
                .workspaceChatRowStyle()
                WorkspaceScreenStatus(state: .loading(title: "Загружаем проекты"))
                WorkspaceScreenStatus(state: .empty(title: "Чатов пока нет", message: nil))
                WorkspaceScreenStatus(state: status)
            }
            .padding(WorkspaceMetrics.Chat.horizontalInset)
        }
        .background {
            WorkspaceColors.background.ignoresSafeArea()
        }
        .task(id: retryPhase) {
            guard retryPhase == .loading else { return }
            do {
                try await Task.sleep(for: .seconds(1))
                retryPhase = .complete
            } catch {
                // Уход из Preview отменяет имитацию запроса.
            }
        }
        .alert(
            Text(verbatim: selectedTitle ?? ""),
            isPresented: Binding(
                get: { selectedTitle != nil },
                set: { if !$0 { selectedTitle = nil } }
            )
        ) {
            Button("Закрыть", role: .cancel) {}
        }
    }

    /// Даёт проверить смену ошибки на индикатор загрузки и пустой список.
    private var status: WorkspaceScreenStatus.State {
        switch retryPhase {
        case .ready:
            .error(
                title: "Не удалось загрузить чаты",
                message: "Проверьте подключение к интернету.",
                retryTitle: "Повторить"
            ) {
                retryPhase = .loading
            }
        case .loading:
            .loading(title: "Загружаем чаты")
        case .complete:
            .empty(title: "Чатов пока нет", message: nil)
        }
    }
}

#Preview("Списки и состояния") {
    WorkspaceListComponentsPreview()
        .preferredColorScheme(.dark)
}

#Preview("Списки и состояния с крупным текстом") {
    WorkspaceListComponentsPreview()
        .preferredColorScheme(.light)
        .environment(\.dynamicTypeSize, .accessibility3)
}
#endif
