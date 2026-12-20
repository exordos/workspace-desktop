import SwiftUI
import UIKit

/// Цвета оболочки iOS, которые подстраиваются под системную тему.
enum WorkspaceColors {
    static let background = themed(light: .systemBackground, dark: rgb(0x1B1B1D))
    static let primaryText = themed(light: rgb(0x1B1B1D), dark: .white)
    static let secondaryText = themed(light: .secondaryLabel, dark: rgb(0x999999))
    static let accent = themed(light: .systemBlue, dark: rgb(0xFF8438))
    static let error = themed(light: .systemRed, dark: rgb(0xF04C4C))

    private static let subtleSurface = themed(
        light: .secondarySystemBackground,
        dark: UIColor.white.withAlphaComponent(0.05)
    )

    /// Цвет строки в списке проектов.
    enum Project {
        static let rowFill = subtleSurface
    }

    /// Цвета полей и основных действий на экранах входа.
    enum Auth {
        static let fieldFill = subtleSurface
        static let actionFill = themed(light: .label, dark: rgb(0xFF8438))
        static let actionText = themed(light: .systemBackground, dark: rgb(0x1B1B1D))
        static let disabledActionFill = themed(light: .tertiarySystemFill, dark: rgb(0x4B4B4B))
        static let loadingActionText = themed(light: rgb(0x454545), dark: rgb(0xC4C4C4))
        static let disabledActionText = themed(light: .secondaryLabel, dark: rgb(0x707070))
    }

    /// Цвета списка чатов и поиска в нём.
    enum Chat {
        /// Передаёт цвет темы из каталога, с нейтральной меткой при отсутствии цвета.
        static func topicAccent(_ rgb: UInt32?) -> Color {
            guard let rgb else { return secondaryText }
            return Color(
                red: Double((rgb >> 16) & 255) / 255,
                green: Double((rgb >> 8) & 255) / 255,
                blue: Double(rgb & 255) / 255
            )
        }

        static let rowFill = themed(light: rgb(0xF2F4FA), dark: rgb(0x333333))
        static let outgoingBubble = themed(light: rgb(0xE7EAFD), dark: rgb(0x47382B))
        static let quoteIncoming = themed(light: rgb(0xE5E8F8), dark: rgb(0x47382B))
        static let quoteOutgoing = themed(light: rgb(0xD8DFFC), dark: rgb(0x704825))
        static let reactionFill = themed(light: rgb(0xE5E8F1), dark: rgb(0x4B4B4B))
        static let secondaryText = themed(light: rgb(0x6E6E6E), dark: rgb(0x999999))
        static let accent = themed(light: rgb(0x7786F6), dark: rgb(0xFF8438))
    }

    /// Оставляет выбор цвета за текущей системной темой, в том числе в Preview.
    private static func themed(light: UIColor, dark: UIColor) -> Color {
        Color(uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark ? dark : light
        })
    }

    /// Переводит цвет макета из RGB в системное представление iOS.
    private static func rgb(_ hex: UInt32) -> UIColor {
        UIColor(
            red: CGFloat((hex >> 16) & 0xFF) / 255,
            green: CGFloat((hex >> 8) & 0xFF) / 255,
            blue: CGFloat(hex & 0xFF) / 255,
            alpha: 1
        )
    }
}

/// Размеры в точках. Минимальная высота даёт контролам расти вместе с текстом.
enum WorkspaceMetrics {
    /// Отступы и геометрия формы входа.
    enum Auth {
        static let horizontalInset: CGFloat = 20
        static let controlMinHeight: CGFloat = 44
        static let controlCornerRadius: CGFloat = 8
        static let controlPadding: CGFloat = 8
        static let formSpacing: CGFloat = 12
        static let rowSpacing: CGFloat = 8
    }

    /// Отступы и геометрия поиска и строк списка.
    enum Chat {
        static let horizontalInset: CGFloat = 12
        static let searchMinHeight: CGFloat = 36
        static let rowMinHeight: CGFloat = 64
        static let cornerRadius: CGFloat = 8
        static let rowPadding: CGFloat = 8
        static let rowSpacing: CGFloat = 12
    }
}

/// Шрифты интерфейса. iOS меняет их размеры через Dynamic Type.
enum WorkspaceType {
    static let messageBody = Font.custom("Inter-Regular", size: 14, relativeTo: .subheadline)
    static let messengerListTitle = Font.custom("Inter-Medium", size: 14, relativeTo: .subheadline)
    static let messengerListCaption = Font.custom("Inter-Regular", size: 12, relativeTo: .caption)
    static let label: Font = .subheadline.weight(.medium)
    static let heading: Font = .callout.weight(.medium)
    static let organization: Font = .title3.weight(.medium)
    static let body: Font = .subheadline
    static let caption: Font = .footnote
}
