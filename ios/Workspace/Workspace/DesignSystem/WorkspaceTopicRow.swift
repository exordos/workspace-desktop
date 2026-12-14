import SwiftUI

/// Отображает переданные экраном данные темы без собственной навигации.
struct WorkspaceTopicRow: View {
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    let title: String
    let preview: String?
    var time: String? = nil
    let unreadCount: UInt64?
    let isSelected: Bool
    var accentColor: Color? = nil

    var body: some View {
        VStack(alignment: .trailing, spacing: 0) {
            HStack(alignment: .top, spacing: 8) {
            VStack(alignment: .leading, spacing: 0) {
                Text(verbatim: title)
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(WorkspaceColors.primaryText)
                if let preview, !preview.isEmpty {
                    Text(verbatim: preview)
                        .font(.caption)
                        .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                        .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            if !dynamicTypeSize.isAccessibilitySize { metadata }
            }
            if dynamicTypeSize.isAccessibilitySize { metadata }
        }
        .padding(.leading, 24)
        .padding(.trailing, 8)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, minHeight: 64, alignment: .leading)
        .background {
            if isSelected {
                RoundedRectangle(cornerRadius: 8)
                    .fill(WorkspaceColors.Chat.rowFill)
            }
        }
        .overlay(alignment: .leading) {
            if let accentColor {
                RoundedRectangle(cornerRadius: 1.5)
                    .fill(accentColor)
                    .frame(width: 3)
                    .padding(.leading, 12)
                    .padding(.vertical, 8)
                    .accessibilityHidden(true)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }

    private var metadata: some View {
        VStack(alignment: .trailing, spacing: 0) {
            if let unreadCount, unreadCount > 0 {
                Text(unreadCount, format: .number.grouping(.never))
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1)
                    .background(Color.red, in: Capsule())
                    .accessibilityHidden(true)
            }
            if let time, !time.isEmpty {
                Text(verbatim: time)
                    .font(.caption)
                    .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                    .lineLimit(1)
            }
        }
    }

}
