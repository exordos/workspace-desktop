import SwiftUI

/// Строка каталога показывает данные чата или стрима, подготовленные экраном.
struct WorkspaceStreamRow<Avatar: View>: View {
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    let title: String
    var topicTitle: String? = nil
    let preview: String?
    var author: String? = nil
    let time: String?
    let unreadCount: UInt64?
    let isPinned: Bool
    var isSelected: Bool = false
    @ViewBuilder let avatar: () -> Avatar

    var body: some View {
        VStack(alignment: .trailing, spacing: 0) {
            content
            if dynamicTypeSize.isAccessibilitySize { metadata }
        }
        .foregroundStyle(WorkspaceColors.primaryText)
        .padding(WorkspaceMetrics.Chat.rowPadding)
        .frame(maxWidth: .infinity, minHeight: WorkspaceMetrics.Chat.rowMinHeight, alignment: .leading)
        .contentShape(Rectangle())
        .background(
            isSelected ? WorkspaceColors.Chat.rowFill : Color.clear,
            in: RoundedRectangle(cornerRadius: WorkspaceMetrics.Chat.cornerRadius)
        )
        .accessibilityElement(children: .combine)
    }

    private var content: some View {
        HStack(alignment: .center, spacing: WorkspaceMetrics.Chat.rowSpacing) {
            avatar()
                .frame(width: 40, height: 40)
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline, spacing: 4) {
                    Text(verbatim: title)
                    if let topicTitle, !topicTitle.isEmpty {
                        Text(verbatim: "# \(topicTitle)")
                    }
                }
                .font(WorkspaceType.messengerListTitle)
                .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)

                if let preview, !preview.isEmpty {
                    previewText(preview)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            if !dynamicTypeSize.isAccessibilitySize {
                metadata
            }
        }
    }

    private func previewText(_ preview: String) -> some View {
        (Text(verbatim: author.map { "\($0): " } ?? "")
            .foregroundColor(WorkspaceColors.Chat.accent)
         + Text(verbatim: preview).foregroundColor(WorkspaceColors.Chat.secondaryText))
            .font(WorkspaceType.messengerListCaption)
            .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
    }

    private var metadata: some View {
            VStack(alignment: .trailing, spacing: 0) {
                HStack(spacing: 8) {
                    if isPinned {
                        Image(systemName: "pin.fill")
                            .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                            .accessibilityLabel("Pinned in folder")
                    }
                    if let unreadCount, unreadCount > 0 {
                        Text(verbatim: String(unreadCount))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 5)
                            .background(Color.red, in: Capsule())
                            .accessibilityHidden(true)
                    }
                }
                .font(WorkspaceType.messengerListCaption)
                .frame(minHeight: 20, alignment: .trailing)

                if let time, !time.isEmpty {
                    Text(verbatim: time)
                        .font(WorkspaceType.messengerListCaption)
                        .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                        .lineLimit(1)
                }
            }
            .fixedSize(horizontal: true, vertical: false)
    }

}


/// Показывает инициалы, когда каталог не передал изображение собеседника.
struct WorkspaceCatalogAvatar: View {
    let title: String

    /// Рисует запасной аватар для строк каталога и боковой панели.
    var body: some View {
        Circle()
            .fill(WorkspaceColors.Chat.rowFill)
            .overlay {
                Text(verbatim: initials)
                    .font(WorkspaceType.label)
                    .foregroundStyle(WorkspaceColors.Chat.secondaryText)
            }
            .accessibilityHidden(true)
    }

    /// Берёт первые буквы первых двух частей имени.
    private var initials: String {
        title.split(whereSeparator: \.isWhitespace).prefix(2).compactMap(\.first).map(String.init).joined().uppercased()
    }
}
