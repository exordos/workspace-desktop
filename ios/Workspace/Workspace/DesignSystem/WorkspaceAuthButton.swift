import SwiftUI

/// Основная кнопка формы входа. На время запроса блокирует повторное нажатие.
struct WorkspaceAuthButton: View {
    let title: String
    var isEnabled = true
    var isLoading = false
    var loadingAccessibilityValue = workspaceLocalized("Loading")
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
                if isLoading {
                    ProgressView()
                        .tint(WorkspaceColors.Auth.loadingActionText)
                        .accessibilityHidden(true)
                }

                Text(verbatim: title)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .buttonStyle(AuthButtonStyle(isLoading: isLoading))
        .disabled(!isEnabled || isLoading)
        .accessibilityValue(Text(verbatim: isLoading ? loadingAccessibilityValue : ""))
    }
}

/// Использует обычную реакцию Button на нажатие и цвета формы для каждого состояния.
private struct AuthButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled

    let isLoading: Bool

    /// Оставляет подпись читаемой, пока нажатие заблокировано запросом.
    private var titleColor: Color {
        if isLoading {
            return WorkspaceColors.Auth.loadingActionText
        }
        return isEnabled ? WorkspaceColors.Auth.actionText : WorkspaceColors.Auth.disabledActionText
    }

    /// Применяет к кнопке общую геометрию формы и цвета текущего состояния.
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(WorkspaceType.label)
            .foregroundStyle(titleColor)
            .padding(WorkspaceMetrics.Auth.controlPadding)
            .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Auth.controlMinHeight)
            .background(
                isEnabled ? WorkspaceColors.Auth.actionFill : WorkspaceColors.Auth.disabledActionFill,
                in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.controlCornerRadius)
            )
            .contentShape(RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.controlCornerRadius))
            .opacity(configuration.isPressed ? 0.8 : 1)
    }
}
