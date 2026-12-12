import SwiftUI
import UIKit

/// Поле формы входа с нативным вводом, фокусом и сообщением об ошибке.
struct WorkspaceAuthField: View {
    /// Определяет, виден ли введённый текст.
    enum Kind {
        case regular
        case secure
    }

    private let title: String
    @Binding private var text: String
    private let kind: Kind
    private let keyboardType: UIKeyboardType
    private let textContentType: UITextContentType?
    private let submitLabel: SubmitLabel
    private let error: String?
    private let focus: FocusState<Bool>.Binding?
    private let onSubmit: () -> Void
    @FocusState private var localFocus: Bool

    /// Принимает состояние формы. Передайте фокус, если экран переключает поля с клавиатуры.
    init(
        title: String,
        text: Binding<String>,
        kind: Kind = .regular,
        keyboardType: UIKeyboardType = .default,
        textContentType: UITextContentType? = nil,
        submitLabel: SubmitLabel = .done,
        error: String? = nil,
        focus: FocusState<Bool>.Binding? = nil,
        onSubmit: @escaping () -> Void = {}
    ) {
        self.title = title
        self._text = text
        self.kind = kind
        self.keyboardType = keyboardType
        self.textContentType = textContentType
        self.submitLabel = submitLabel
        self.error = error
        self.focus = focus
        self.onSubmit = onSubmit
    }

    var body: some View {
        let fieldFocus = focus ?? $localFocus
        let shape = RoundedRectangle(cornerRadius: WorkspaceMetrics.Auth.controlCornerRadius)

        VStack(alignment: .leading, spacing: WorkspaceMetrics.Auth.rowSpacing) {
            input
                .textFieldStyle(.plain)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .keyboardType(keyboardType)
                .textContentType(textContentType)
                .submitLabel(submitLabel)
                .onSubmit(onSubmit)
                .focused(fieldFocus)
                .font(WorkspaceType.body)
                .foregroundStyle(WorkspaceColors.primaryText)
                .tint(WorkspaceColors.accent)
                .padding(WorkspaceMetrics.Auth.controlPadding)
                .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Auth.controlMinHeight, alignment: .leading)
                .background {
                    shape.fill(WorkspaceColors.Auth.fieldFill)
                        .onTapGesture { fieldFocus.wrappedValue = true }
                        .accessibilityHidden(true)
                }
                .overlay {
                    shape.strokeBorder(borderColor(isFocused: fieldFocus.wrappedValue), lineWidth: 1)
                        .allowsHitTesting(false)
                }
                .accessibilityLabel(Text(verbatim: [title, error].compactMap { $0 }.joined(separator: ", ")))

            if let error {
                Text(verbatim: error)
                    .font(WorkspaceType.caption)
                    .foregroundStyle(WorkspaceColors.error)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityHidden(true)
            }
        }
    }

    /// Выбирает системный редактор с учётом того, можно ли показывать текст.
    @ViewBuilder
    private var input: some View {
        let prompt = Text(verbatim: title).foregroundStyle(WorkspaceColors.secondaryText)
        switch kind {
        case .regular:
            TextField(text: $text, prompt: prompt) { Text(verbatim: title) }
        case .secure:
            SecureField(text: $text, prompt: prompt) { Text(verbatim: title) }
        }
    }

    /// Оставляет рамку фокуса видимой, пока пользователь исправляет ошибку.
    private func borderColor(isFocused: Bool) -> Color {
        if isFocused {
            return WorkspaceColors.accent
        }
        return error == nil ? .clear : WorkspaceColors.error
    }
}
