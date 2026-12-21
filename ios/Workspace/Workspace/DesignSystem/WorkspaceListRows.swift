import SwiftUI

/// Строка проекта с названием и необязательной подписью.
struct WorkspaceProjectRow: View {
    private static let minimumHeight: CGFloat = 56
    private static let iconSize: CGFloat = 24

    let title: String
    let subtitle: String?
    var systemImage = "folder"
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: WorkspaceMetrics.Auth.rowSpacing) {
                Image(systemName: systemImage)
                    .font(.system(size: Self.iconSize))
                    .frame(width: Self.iconSize, height: Self.iconSize)
                    .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: 0) {
                    Text(verbatim: title)
                        .font(WorkspaceType.heading)
                    if let subtitle, !subtitle.isEmpty {
                        Text(verbatim: subtitle)
                            .font(WorkspaceType.body)
                            .foregroundStyle(WorkspaceColors.secondaryText)
                    }
                }
            }
        }
        .buttonStyle(WorkspaceListRowStyle(
            minimumHeight: Self.minimumHeight,
            fill: WorkspaceColors.Project.rowFill
        ))
    }
}

/// Строка чата принимает готовый аватар и текст, подготовленный экраном.
struct WorkspaceChatRow<Avatar: View>: View {
    private static var avatarSize: CGFloat { 40 }

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    let title: String
    let preview: String?
    let time: String?
    @ViewBuilder let avatar: () -> Avatar

    var body: some View {
        HStack(alignment: .top, spacing: WorkspaceMetrics.Chat.rowSpacing) {
            avatar()
                .frame(width: Self.avatarSize, height: Self.avatarSize)
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 0) {
                headerLayout {
                    Text(verbatim: title)
                        .font(WorkspaceType.label)
                        .layoutPriority(1)
                    if let time, !time.isEmpty {
                        Text(verbatim: time)
                            .font(WorkspaceType.caption)
                            .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                    }
                }
                if let preview, !preview.isEmpty {
                    Text(verbatim: preview)
                        .font(WorkspaceType.caption)
                        .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                        .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    /// При крупном тексте переносит время на отдельную строку.
    private var headerLayout: AnyLayout {
        if dynamicTypeSize.isAccessibilitySize {
            AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
        } else {
            AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: WorkspaceMetrics.Chat.rowPadding))
        }
    }
}

extension View {
    /// Сохраняет оформление строки для обычной кнопки и ссылки навигации.
    func workspaceChatRowStyle() -> some View {
        buttonStyle(WorkspaceListRowStyle(
            minimumHeight: WorkspaceMetrics.Chat.rowMinHeight,
            fill: WorkspaceColors.Chat.rowFill
        ))
    }
}

/// Закруглённый фон и активная область на всю ширину строки.
private struct WorkspaceListRowStyle: ButtonStyle {
    @Environment(\.workspaceCompactChatRows) private var compact
    let minimumHeight: CGFloat
    let fill: Color

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: WorkspaceMetrics.Chat.cornerRadius)
        configuration.label
            .foregroundStyle(WorkspaceColors.primaryText)
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
            .padding(WorkspaceMetrics.Chat.rowPadding)
            .padding(.vertical, compact && minimumHeight == WorkspaceMetrics.Chat.rowMinHeight ? -4 : 0)
            .frame(maxWidth: .infinity, minHeight: compact && minimumHeight == WorkspaceMetrics.Chat.rowMinHeight ? 52 : minimumHeight, alignment: .leading)
            .background(fill, in: shape)
            .contentShape(shape)
            .opacity(configuration.isPressed ? 0.75 : 1)
    }
}
