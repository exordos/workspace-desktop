import SwiftUI

/// Ввод учётных данных для выбранной организации.
struct WorkspaceCredentialsScreen: View {
    /// Имя и логотип приходят от владельца сценария, если они известны.
    struct Organization {
        let title: String?
        let origin: String
        var logo: Image? = nil
    }

    /// Состояние запроса, которое экран получает от владельца сценария.
    enum State: Equatable {
        case ready
        case submitting
        case invalidCredentials
        case noProjects
        case unavailable(message: String)

        var isSubmitting: Bool { self == .submitting }
    }

    let organization: Organization
    @Binding var email: String
    @Binding var password: String
    var state: State = .ready
    /// Владелец сценария сразу отмечает отправку и проверяет, не идёт ли уже запрос.
    let onSubmit: (String, String) -> Void
    let onLeaveOrganization: () -> Void
    var onForgotPassword: (() -> Void)? = nil

    @Environment(\.scenePhase) private var scenePhase
    @FocusState private var emailFocused: Bool
    @FocusState private var passwordFocused: Bool
    @SwiftUI.State private var showsPassword = false

    var body: some View {
        ScrollView {
            VStack(spacing: WorkspaceMetrics.Auth.horizontalInset) {
                organizationHeader
                Divider()
                fields
                actions
            }
            .frame(maxWidth: 440)
            .padding(.horizontal, WorkspaceMetrics.Auth.horizontalInset)
            .padding(.top, 40)
            .padding(.bottom, WorkspaceMetrics.Auth.horizontalInset)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background {
            WorkspaceColors.background.ignoresSafeArea()
        }
        .navigationTitle(Text("Sign in"))
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: scenePhase) { _, phase in
            if phase != .active {
                showsPassword = false
            }
        }
        .onChange(of: state) { _, state in
            if state == .invalidCredentials {
                AccessibilityNotification.Announcement(invalidCredentialsMessage).post()
            } else if state == .noProjects {
                AccessibilityNotification.Announcement(noProjectsTitle).post()
            }
        }
    }

    /// Показывает адрес и доступные данные организации.
    private var organizationHeader: some View {
        VStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
            Group {
                if let logo = organization.logo {
                    logo
                        .resizable()
                        .scaledToFit()
                } else {
                    Image(systemName: "building.2")
                        .font(.largeTitle)
                        .foregroundStyle(WorkspaceColors.secondaryText)
                }
            }
            .frame(width: 116, height: 116)
            .background(
                WorkspaceColors.Auth.fieldFill,
                in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.formSpacing)
            )
            .clipShape(RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.formSpacing))
            .accessibilityHidden(true)
            .padding(.bottom, 4)

            if let title = organization.title, !title.isEmpty {
                Text(verbatim: title)
                    .font(WorkspaceType.organization)
                    .foregroundStyle(WorkspaceColors.primaryText)
                    .accessibilityAddTraits(.isHeader)
            }

            Text(verbatim: organization.origin)
                .font(WorkspaceType.body)
                .foregroundStyle(WorkspaceColors.secondaryText)
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
    }

    /// Связывает почту и пароль с кнопками системной клавиатуры.
    private var fields: some View {
        VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.formSpacing) {
            VStack(alignment: .leading, spacing: 2) {
                fieldLabel("Email")
                WorkspaceAuthField(
                    title: workspaceLocalized("Email"),
                    text: $email,
                    keyboardType: .emailAddress,
                    textContentType: .username,
                    submitLabel: .next,
                    focus: $emailFocused,
                    onSubmit: { passwordFocused = true }
                )
            }

            VStack(alignment: .leading, spacing: 2) {
                fieldLabel("Password")
                HStack(alignment: .top, spacing: WorkspaceMetrics.Auth.rowSpacing) {
                    WorkspaceAuthField(
                        title: workspaceLocalized("Password"),
                        text: $password,
                        kind: showsPassword ? .regular : .secure,
                        textContentType: .password,
                        submitLabel: .go,
                        error: state == .invalidCredentials ? invalidCredentialsMessage : nil,
                        focus: $passwordFocused,
                        onSubmit: submit
                    )
                    .privacySensitive()

                    Button {
                        showsPassword.toggle()
                    } label: {
                        Image(systemName: showsPassword ? "eye" : "eye.slash")
                            .font(WorkspaceType.body)
                            .foregroundStyle(WorkspaceColors.secondaryText)
                            .frame(minWidth: 44, minHeight: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(showsPassword ? Text("Hide password") : Text("Show password"))
                }

                if let onForgotPassword {
                    Button(action: onForgotPassword) {
                        Text("Forgot password?")
                            .font(WorkspaceType.body)
                            .foregroundStyle(WorkspaceColors.accent)
                            .frame(minHeight: 44)
                    }
                    .buttonStyle(.plain)
                    .frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
        }
        .disabled(state.isSubmitting)
    }

    /// Подпись остаётся видимой после заполнения поля.
    private func fieldLabel(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .font(WorkspaceType.body)
            .foregroundStyle(WorkspaceColors.secondaryText)
            .accessibilityHidden(true)
    }

    /// Показывает вход или повтор после временного сбоя, а также выход из организации.
    private var actions: some View {
        VStack(spacing: WorkspaceMetrics.Auth.formSpacing) {
            if state == .noProjects {
                WorkspaceScreenStatus(
                    state: .empty(
                        title: noProjectsTitle,
                        message: workspaceLocalized("Ask your organization’s administrator for project access.")
                    )
                )
            }

            if case let .unavailable(message) = state, hasCredentials {
                WorkspaceScreenStatus(
                    state: .error(
                        title: workspaceLocalized("Couldn’t sign in"),
                        message: message,
                        retryTitle: workspaceLocalized("Try again"),
                        retry: submit
                    )
                )
            } else {
                WorkspaceAuthButton(
                    title: workspaceLocalized("Sign in"),
                    isEnabled: hasCredentials,
                    isLoading: state.isSubmitting,
                    loadingAccessibilityValue: workspaceLocalized("Signing in"),
                    action: submit
                )
            }

            Button(action: leaveOrganization) {
                Label("Leave organization", systemImage: "rectangle.portrait.and.arrow.right")
                    .font(WorkspaceType.label)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(WorkspaceColors.error)
                    .padding(WorkspaceMetrics.Auth.controlPadding)
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .overlay {
                        RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.controlCornerRadius)
                            .strokeBorder(WorkspaceColors.error)
                    }
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
    }

    private var invalidCredentialsMessage: String {
        workspaceLocalized("Incorrect email or password.")
    }

    /// Использует одинаковый заголовок на экране и в объявлении VoiceOver.
    private var noProjectsTitle: String {
        workspaceLocalized("No projects available")
    }

    /// Проверяет заполненность полей. Допустимость данных определяет общее ядро.
    private var hasCredentials: Bool {
        !email.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !password.isEmpty
    }

    /// Для кнопки и клавиатуры действует одно условие отправки.
    private func submit() {
        guard hasCredentials, !state.isSubmitting else { return }
        dismissKeyboard()
        onSubmit(email, password)
    }

    /// Передаёт владельцу сценария выход и отмену текущей попытки.
    private func leaveOrganization() {
        dismissKeyboard()
        onLeaveOrganization()
    }

    /// При уходе с ввода пароль снова скрыт.
    private func dismissKeyboard() {
        emailFocused = false
        passwordFocused = false
        showsPassword = false
    }
}

#if DEBUG
/// Тестовые данные имитируют ответы IAM без подключения к сети.
private struct WorkspaceCredentialsPreview: View {
    @State var email = ""
    @State var password = ""
    @State var state: WorkspaceCredentialsScreen.State = .ready

    var body: some View {
        NavigationStack {
            WorkspaceCredentialsScreen(
                organization: .init(title: "Example", origin: "https://example.com"),
                email: $email,
                password: $password,
                state: state,
                onSubmit: { _, _ in state = .invalidCredentials },
                onLeaveOrganization: {
                    email = ""
                    password = ""
                    state = .ready
                }
            )
            .onChange(of: email) { _, _ in clearError() }
            .onChange(of: password) { _, _ in clearError() }
        }
        .preferredColorScheme(.dark)
    }

    private func clearError() {
        if state == .invalidCredentials {
            state = .ready
        }
    }
}

#Preview("Вход · пустые поля") {
    WorkspaceCredentialsPreview()
}

#Preview("Вход · заполнено") {
    WorkspaceCredentialsPreview(email: "email@example.com", password: "example password")
}

#Preview("Вход · отправка") {
    WorkspaceCredentialsPreview(
        email: "email@example.com",
        password: "example password",
        state: .submitting
    )
}

#Preview("Вход · неверные данные") {
    WorkspaceCredentialsPreview(
        email: "email@example.com",
        password: "example password",
        state: .invalidCredentials
    )
}

#Preview("Вход · крупный текст и повтор") {
    WorkspaceCredentialsPreview(
        email: "email@example.com",
        password: "example password",
        state: .unavailable(message: "The organization couldn’t be reached.")
    )
    .environment(\.dynamicTypeSize, .accessibility3)
}
#endif
