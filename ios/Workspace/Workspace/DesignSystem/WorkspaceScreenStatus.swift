import SwiftUI

/// Сообщение для списка, пока его данные недоступны.
struct WorkspaceScreenStatus: View {
    /// Экран передаёт готовый текст и отвечает за повтор запроса.
    enum State {
        case loading(title: String)
        case empty(title: String, message: String?)
        case error(title: String, message: String?, retryTitle: String, retry: () -> Void)
    }

    let state: State

    var body: some View {
        VStack(spacing: WorkspaceMetrics.Auth.formSpacing) {
            switch state {
            case let .loading(title):
                ProgressView {
                    Text(verbatim: title)
                        .font(WorkspaceType.body)
                        .foregroundStyle(WorkspaceColors.secondaryText)
                }
            case let .empty(title, message):
                description(title: title, message: message)
            case let .error(title, message, retryTitle, retry):
                description(title: title, message: message)
                Button(action: retry) {
                    Text(verbatim: retryTitle)
                        .font(WorkspaceType.label)
                        .frame(minHeight: 44)
                }
                .buttonStyle(.bordered)
                .tint(WorkspaceColors.accent)
            }
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
        .padding(WorkspaceMetrics.Auth.horizontalInset)
        .frame(maxWidth: .infinity)
    }

    /// Объединяет заголовок и пояснение для чтения VoiceOver.
    private func description(title: String, message: String?) -> some View {
        VStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
            Text(verbatim: title)
                .font(WorkspaceType.heading)
                .foregroundStyle(WorkspaceColors.primaryText)
            if let message, !message.isEmpty {
                Text(verbatim: message)
                    .font(WorkspaceType.body)
                    .foregroundStyle(WorkspaceColors.secondaryText)
            }
        }
        .accessibilityElement(children: .combine)
    }
}
