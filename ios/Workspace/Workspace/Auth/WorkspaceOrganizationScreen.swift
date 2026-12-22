import SwiftUI

/// Первый шаг входа. Экран передаёт выбранный адрес владельцу сценария.
struct WorkspaceOrganizationScreen: View {
    /// Организация, которую сборка может предложить рядом с ручным вводом.
    struct Configuration {
        struct Organization {
            let title: String
            let origin: String
        }

        /// Публичная организация для штатной формы входа и добавления аккаунта.
        static let publicService = Self(preconfigured: .init(
            title: "Exordos Core Public",
            origin: "https://workspace.exordos.com"
        ))

        var preconfigured: Organization? = nil
    }

    /// Результат проверки приходит от владельца сценария.
    enum State {
        case ready
        case checking
        case invalidAddress(message: String)
        case unavailable(message: String, retry: () -> Void)

        var isChecking: Bool {
            if case .checking = self { return true }
            return false
        }

        var fieldError: String? {
            if case let .invalidAddress(message) = self { return message }
            return nil
        }
    }

    @Binding var address: String
    let configuration: Configuration
    var state: State = .ready
    let onFillAddress: (String) -> Void
    let onSelect: (String) -> Void

    @FocusState private var addressFocused: Bool

    var body: some View {
        ScrollView {
            VStack(spacing: 64) {
                introduction

                VStack(spacing: WorkspaceMetrics.Auth.horizontalInset) {
                    manualEntry

                    if case let .unavailable(message, retry) = state {
                        WorkspaceScreenStatus(
                            state: .error(
                                title: workspaceLocalized("Couldn’t connect to the organization"),
                                message: message,
                                retryTitle: workspaceLocalized("Try again"),
                                retry: {
                                    addressFocused = false
                                    retry()
                                }
                            )
                        )
                    }

                    if let organization = configuration.preconfigured {
                        alternative(organization)
                    }
                }
            }
            .frame(maxWidth: 440)
            .padding(.horizontal, WorkspaceMetrics.Auth.horizontalInset)
            .padding(.top, 56)
            .padding(.bottom, WorkspaceMetrics.Auth.horizontalInset)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background {
            WorkspaceColors.background.ignoresSafeArea()
        }
        .navigationTitle(Text("Sign in"))
        .navigationBarTitleDisplayMode(.inline)
    }

    /// Подсказывает, какой адрес нужен для продолжения.
    private var introduction: some View {
        VStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
            Text("Welcome")
                .font(WorkspaceType.organization)
                .foregroundStyle(WorkspaceColors.primaryText)
                .accessibilityAddTraits(.isHeader)

            Text("Enter your organization’s address to continue.")
                .font(WorkspaceType.body)
                .foregroundStyle(WorkspaceColors.secondaryText)
        }
        .frame(maxWidth: 270)
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
    }

    /// Связывает ввод, кнопку и клавиатуру с одним действием.
    private var manualEntry: some View {
        VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.horizontalInset) {
            VStack(alignment: .leading, spacing: 2) {
                let fieldTitle = workspaceLocalized("Organization address")

                Text(verbatim: fieldTitle)
                    .font(WorkspaceType.body)
                    .foregroundStyle(WorkspaceColors.secondaryText)
                    .accessibilityHidden(true)

                WorkspaceAuthField(
                    title: "https://",
                    text: $address,
                    keyboardType: .URL,
                    textContentType: .URL,
                    submitLabel: .go,
                    error: state.fieldError,
                    focus: $addressFocused,
                    onSubmit: submitAddress
                )
                .accessibilityLabel(Text(verbatim: [fieldTitle, state.fieldError].compactMap { $0 }.joined(separator: ", ")))
                .disabled(state.isChecking)
            }

            WorkspaceAuthButton(
                title: workspaceLocalized("Sign in"),
                isEnabled: hasAddress,
                isLoading: state.isChecking,
                loadingAccessibilityValue: workspaceLocalized("Checking organization"),
                action: submitAddress
            )
        }
    }

    /// Показывает дополнительный вариант, если он задан при запуске.
    private func alternative(_ organization: Configuration.Organization) -> some View {
        VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.horizontalInset) {
            HStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
                Rectangle()
                    .fill(WorkspaceColors.secondaryText.opacity(0.25))
                    .frame(height: 1)
                Text("or")
                    .font(WorkspaceType.body)
                    .foregroundStyle(WorkspaceColors.secondaryText)
                Rectangle()
                    .fill(WorkspaceColors.secondaryText.opacity(0.25))
                    .frame(height: 1)
            }
            .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.rowSpacing) {
                Text("You can connect to our public server:")
                    .font(WorkspaceType.body)
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .fixedSize(horizontal: false, vertical: true)

                Button {
                    addressFocused = false
                    onFillAddress(organization.origin)
                } label: {
                    HStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
                        Image(systemName: "building.2.fill")
                            .frame(width: 36, height: 36)
                            .foregroundStyle(WorkspaceColors.accent)
                            .accessibilityHidden(true)

                        Text(verbatim: organization.title)
                            .font(WorkspaceType.body)
                            .foregroundStyle(WorkspaceColors.primaryText)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(WorkspaceMetrics.Auth.controlPadding)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        WorkspaceColors.Auth.fieldFill,
                        in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.controlCornerRadius)
                    )
                }
                .buttonStyle(.plain)
                .disabled(state.isChecking)
                .accessibilityHint("Fills in the organization address")
                .accessibilityIdentifier("workspace.auth.default-organization")
            }
        }
    }

    /// Пустой ввод отключает отправку. Сам адрес проверяет общее ядро.
    private var hasAddress: Bool {
        !address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Передаёт ручной ввод только после заполнения поля.
    private func submitAddress() {
        guard hasAddress else { return }
        select(address)
    }

    /// Скрывает клавиатуру и передаёт адрес без изменений.
    private func select(_ origin: String) {
        guard !state.isChecking else { return }
        addressFocused = false
        onSelect(origin)
    }
}

#if DEBUG
/// Показывает состояния экрана без сетевых запросов.
private struct WorkspaceOrganizationPreview: View {
    @State var address = ""
    var state: WorkspaceOrganizationScreen.State = .ready
    var configuration = WorkspaceOrganizationScreen.Configuration(
        preconfigured: .init(title: "Exordos public", origin: "https://example.com")
    )

    var body: some View {
        NavigationStack {
            WorkspaceOrganizationScreen(
                address: $address,
                configuration: configuration,
                state: state,
                onFillAddress: { address = $0 },
                onSelect: { _ in }
            )
        }
    }
}

#Preview("Выбор организации") {
    WorkspaceOrganizationPreview()
        .preferredColorScheme(.dark)
}

#Preview("Организация · исправление адреса") {
    WorkspaceOrganizationPreview(
        address: "example",
        state: .invalidAddress(message: "Проверьте адрес организации."),
        configuration: .init()
    )
    .environment(\.dynamicTypeSize, .accessibility3)
}

#Preview("Организация · проверка") {
    WorkspaceOrganizationPreview(address: "example.com", state: .checking)
}

#Preview("Организация · повтор запроса") {
    WorkspaceOrganizationPreview(
        address: "example.com",
        state: .unavailable(message: "Сервер не ответил.", retry: {})
    )
}
#endif
