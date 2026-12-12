#if DEBUG
import SwiftUI

/// Образцы формы входа и списка чатов на фиксированных данных.
struct WorkspaceTokensPreview: View {
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                auth
                    .padding(.horizontal, WorkspaceMetrics.Auth.horizontalInset)
                chat
                    .padding(.horizontal, WorkspaceMetrics.Chat.horizontalInset)
            }
            .padding(.vertical, 16)
        }
        .background {
            WorkspaceColors.background.ignoresSafeArea()
        }
        .foregroundStyle(WorkspaceColors.primaryText)
    }

    private var auth: some View {
        VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.formSpacing) {
            Text("Workspace")
                .font(WorkspaceType.organization)

            VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.rowSpacing) {
                Text("Адрес организации")
                    .font(WorkspaceType.heading)
                authControl("workspace.example", text: WorkspaceColors.primaryText, fill: WorkspaceColors.Auth.fieldFill, alignment: .leading)
                Text("Проверьте адрес организации")
                    .font(WorkspaceType.caption)
                    .foregroundStyle(WorkspaceColors.error)
            }

            authControl("Продолжить", text: WorkspaceColors.Auth.actionText, fill: WorkspaceColors.Auth.actionFill)
            authControl("Продолжить", text: WorkspaceColors.Auth.disabledActionText, fill: WorkspaceColors.Auth.disabledActionFill)
                .accessibilityLabel("Продолжить, недоступно")
        }
    }

    private var chat: some View {
        VStack(alignment: .leading, spacing: WorkspaceMetrics.Chat.rowSpacing) {
            Label("Поиск", systemImage: "magnifyingglass")
                .font(WorkspaceType.body)
                .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                .padding(.horizontal, WorkspaceMetrics.Chat.rowPadding)
                .padding(.vertical, 4)
                .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Chat.searchMinHeight, alignment: .leading)
                .background(WorkspaceColors.Chat.rowFill, in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Chat.cornerRadius))

            HStack(spacing: WorkspaceMetrics.Chat.rowSpacing) {
                Image(systemName: "person.crop.circle.fill")
                    .font(.title2)
                    .foregroundStyle(WorkspaceColors.Chat.accent)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    Text("Команда Workspace")
                        .font(WorkspaceType.label)
                    Text("Обсуждение следующего релиза")
                        .font(WorkspaceType.body)
                        .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                }
            }
            .padding(WorkspaceMetrics.Chat.rowPadding)
            .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Chat.rowMinHeight, alignment: .leading)
            .background(WorkspaceColors.Chat.rowFill, in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Chat.cornerRadius))
        }
    }

    /// Показывает геометрию и цвета контрола без зависимости от экрана входа.
    private func authControl(
        _ title: String,
        text: Color,
        fill: Color,
        alignment: Alignment = .center
    ) -> some View {
        Text(title)
            .font(WorkspaceType.label)
            .foregroundStyle(text)
            .padding(WorkspaceMetrics.Auth.controlPadding)
            .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Auth.controlMinHeight, alignment: alignment)
            .background(fill, in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.controlCornerRadius))
    }
}

#Preview("Тёмная тема") {
    WorkspaceTokensPreview()
        .preferredColorScheme(.dark)
}

#Preview("Светлая тема") {
    WorkspaceTokensPreview()
        .preferredColorScheme(.light)
}

#Preview("Крупный текст") {
    WorkspaceTokensPreview()
        .environment(\.dynamicTypeSize, .accessibility3)
}
#endif
