import SwiftUI

/// Показывает доступные организации и передаёт действия владельцу оболочки.
struct WorkspaceAccountSwitcher: View {
    /// Отображаемые данные одного владельца активной сессии.
    struct Row: Identifiable {
        let id: WorkspaceSignedInScope.ID // Контекст и поколение показанной строки.
        let owner: OwnerContext // Владелец для отметки текущего аккаунта.
        let title: String // Подтверждённое имя или адрес организации.
        var subtitle: String? = nil // Уточнение, если доступно из контекста.
    }

    let rows: [Row] // Активные аккаунты в порядке профиля.
    let selectedID: OwnerContext? // Владелец, чьи данные открыты в оболочке.
    let onSelect: (WorkspaceSignedInScope.ID) -> Void // Выбор аккаунта.
    let onAdd: () -> Void // Открытие формы добавления организации.

    /// Собирает список и оставляет открытие формы родительскому экрану.
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.rowSpacing) {
                Label("Organizations", systemImage: "building.2")
                    .font(WorkspaceType.heading)
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .accessibilityAddTraits(.isHeader)
                    .padding(WorkspaceMetrics.Auth.controlPadding)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        WorkspaceColors.Auth.fieldFill,
                        in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.controlCornerRadius)
                    )

                ForEach(rows) { row in
                    accountButton(row)
                }

                Button(action: onAdd) {
                    Label("Add organization", systemImage: "plus")
                        .font(WorkspaceType.label)
                        .foregroundStyle(WorkspaceColors.accent)
                        .padding(.horizontal, WorkspaceMetrics.Auth.controlPadding)
                        .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Auth.controlMinHeight, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            .padding(WorkspaceMetrics.Auth.horizontalInset)
        }
        .background { WorkspaceColors.background.ignoresSafeArea() }
    }

    /// Отмечает текущий аккаунт галочкой и системным признаком выбора.
    private func accountButton(_ row: Row) -> some View {
        let isSelected = row.owner == selectedID
        return Button {
            onSelect(row.id)
        } label: {
            HStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: row.title)
                        .font(WorkspaceType.body)
                        .foregroundStyle(WorkspaceColors.primaryText)
                    if let subtitle = row.subtitle {
                        Text(verbatim: subtitle)
                            .font(WorkspaceType.caption)
                            .foregroundStyle(WorkspaceColors.secondaryText)
                    }
                }
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)

                Spacer(minLength: 0)
                if isSelected {
                    Image(systemName: "checkmark")
                        .foregroundStyle(WorkspaceColors.accent)
                        .accessibilityHidden(true)
                }
            }
            .padding(WorkspaceMetrics.Auth.controlPadding)
            .frame(minHeight: WorkspaceMetrics.Auth.controlMinHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

#if DEBUG
#Preview("Переключатель организаций") {
    let owner = OwnerContext(
        accountId: "a",
        organizationId: "example",
        server: "https://workspace.example",
        projectId: "team",
        userId: "user"
    )
    let scope = WorkspaceSignedInScope(context: owner, generation: 1, projectName: nil)
    WorkspaceAccountSwitcher(
        rows: [.init(id: scope.id, owner: owner, title: "Workspace", subtitle: "workspace.example")],
        selectedID: owner,
        onSelect: { _ in },
        onAdd: {}
    )
    .preferredColorScheme(.dark)
}
#endif
