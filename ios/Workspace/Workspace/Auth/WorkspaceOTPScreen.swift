import SwiftUI

/// Подтверждение входа после запроса одноразового кода от IAM.
struct WorkspaceOTPScreen: View {
    @Binding var code: String
    let state: WorkspaceAuthCoordinator.OTPState
    let onSubmit: () -> Void
    let onGoBack: () -> Void

    @FocusState private var codeFocused: Bool

    var body: some View {
        ScrollView {
            VStack(spacing: 32) {
                instructions
                codeField
                confirmation
            }
            .frame(maxWidth: 440)
            .padding(.horizontal, WorkspaceMetrics.Auth.horizontalInset)
            .padding(.top, 56)
            .padding(.bottom, WorkspaceMetrics.Auth.horizontalInset)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background { WorkspaceColors.background.ignoresSafeArea() }
        .navigationTitle(Text("Sign in"))
        .navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden()
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                Button {
                    codeFocused = false
                    onGoBack()
                } label: {
                    Image(systemName: "chevron.backward")
                }
                .accessibilityLabel(Text("Back"))
            }
        }
        .onAppear {
            codeFocused = state == .ready
        }
        .onChange(of: state) { _, state in
            if state == .invalidCode {
                codeFocused = true
                AccessibilityNotification.Announcement(invalidCodeMessage).post()
            }
        }
    }

    /// Объясняет, где взять код подтверждения.
    private var instructions: some View {
        VStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
            Text("Enter code")
                .font(WorkspaceType.organization)
                .foregroundStyle(WorkspaceColors.primaryText)
                .accessibilityAddTraits(.isHeader)

            Text("Enter the code from your authenticator app.")
                .font(WorkspaceType.body)
                .foregroundStyle(WorkspaceColors.secondaryText)
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
    }

    /// Оставляет один системный редактор для ввода, вставки и автозаполнения.
    private var codeField: some View {
        WorkspaceAuthField(
            title: workspaceLocalized("One-time code"),
            text: $code,
            keyboardType: .asciiCapable,
            textContentType: .oneTimeCode,
            submitLabel: .go,
            error: state == .invalidCode ? invalidCodeMessage : nil,
            focus: $codeFocused,
            onSubmit: submit
        )
        .disabled(state == .submitting)
        .privacySensitive()
        .accessibilityIdentifier("workspace.auth.otp.code")
    }

    /// После сбоя просит ввести код заново. Координатор очищает отправленный код.
    private var confirmation: some View {
        VStack(spacing: WorkspaceMetrics.Auth.formSpacing) {
            if state == .unavailable {
                WorkspaceScreenStatus(
                    state: .empty(
                        title: workspaceLocalized("Couldn’t confirm the code"),
                        message: workspaceLocalized("Enter a code and try again.")
                    )
                )
            }

            WorkspaceAuthButton(
                title: state == .unavailable ? workspaceLocalized("Try again") : workspaceLocalized("Confirm"),
                isEnabled: hasCode,
                isLoading: state == .submitting,
                loadingAccessibilityValue: workspaceLocalized("Confirming code"),
                action: submit
            )
            .accessibilityIdentifier("workspace.auth.otp.confirm")
        }
    }

    private var invalidCodeMessage: String {
        workspaceLocalized("Incorrect code. Enter a new code and try again.")
    }

    /// Код проверяет IAM. Экран проверяет только, что поле заполнено.
    private var hasCode: Bool {
        !code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Клавиатура и кнопка подтверждают код через одну команду координатора.
    private func submit() {
        guard hasCode, state != .submitting else { return }
        codeFocused = false
        onSubmit()
    }
}

#if DEBUG
/// Состояния OTP для просмотра без сети и действующих учётных данных.
private struct WorkspaceOTPPreview: View {
    @State var code = ""
    @State var state: WorkspaceAuthCoordinator.OTPState = .ready

    var body: some View {
        NavigationStack {
            WorkspaceOTPScreen(
                code: $code,
                state: state,
                onSubmit: {
                    code = ""
                    state = .invalidCode
                },
                onGoBack: {
                    code = ""
                    state = .ready
                }
            )
            .onChange(of: code) { _, code in
                if !code.isEmpty, state == .invalidCode { state = .ready }
            }
        }
        .preferredColorScheme(.dark)
    }
}

#Preview("OTP · ввод кода") {
    WorkspaceOTPPreview()
}

#Preview("OTP · отправка") {
    WorkspaceOTPPreview(state: .submitting)
}

#Preview("OTP · неверный код") {
    WorkspaceOTPPreview(state: .invalidCode)
}

#Preview("OTP · повтор с крупным текстом") {
    WorkspaceOTPPreview(state: .unavailable)
        .environment(\.dynamicTypeSize, .accessibility3)
}
#endif
