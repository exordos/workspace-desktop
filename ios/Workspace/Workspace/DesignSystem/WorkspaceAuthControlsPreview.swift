#if DEBUG
import SwiftUI

/// Даёт проверить переход фокуса, защищённый ввод и состояния кнопки на фиксированных данных.
struct WorkspaceAuthControlsPreview: View {
    @State private var organization = ""
    @State private var password = ""
    @State private var isLoading = false
    @FocusState private var organizationFocused: Bool
    @FocusState private var passwordFocused: Bool

    var body: some View {
        ScrollView {
            VStack(spacing: WorkspaceMetrics.Auth.formSpacing) {
                WorkspaceAuthField(
                    title: "Адрес организации",
                    text: $organization,
                    keyboardType: .URL,
                    submitLabel: .next,
                    error: organization.isEmpty ? "Введите адрес организации" : nil,
                    focus: $organizationFocused
                ) {
                    passwordFocused = true
                }

                WorkspaceAuthField(
                    title: "Пароль",
                    text: $password,
                    kind: .secure,
                    focus: $passwordFocused,
                    onSubmit: submit
                )

                WorkspaceAuthButton(
                    title: "Войти",
                    isEnabled: canSubmit,
                    isLoading: isLoading,
                    loadingAccessibilityValue: "Загрузка",
                    action: submit
                )
            }
            .padding(WorkspaceMetrics.Auth.horizontalInset)
        }
        .background {
            WorkspaceColors.background.ignoresSafeArea()
        }
        .task(id: isLoading) {
            guard isLoading else { return }
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled {
                isLoading = false
            }
        }
    }

    /// Открывает отправку пробы после заполнения обоих полей.
    private var canSubmit: Bool {
        !organization.isEmpty && !password.isEmpty
    }

    /// Скрывает клавиатуру и показывает состояние ожидания на две секунды.
    private func submit() {
        guard canSubmit, !isLoading else { return }
        organizationFocused = false
        passwordFocused = false
        isLoading = true
    }
}

#Preview("Форма входа") {
    WorkspaceAuthControlsPreview()
        .preferredColorScheme(.dark)
}

#Preview("Форма входа с крупным текстом") {
    WorkspaceAuthControlsPreview()
        .environment(\.dynamicTypeSize, .accessibility5)
}
#endif
