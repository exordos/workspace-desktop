import SwiftUI
import UIKit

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

    @Environment(\.workspaceCompactChatRows) private var compact

    var body: some View {
        VStack(alignment: .trailing, spacing: 0) {
            content
            if dynamicTypeSize.isAccessibilitySize { metadata }
        }
        .foregroundStyle(WorkspaceColors.primaryText)
        .padding(.horizontal, WorkspaceMetrics.Chat.rowPadding)
        .padding(.vertical, compact ? 4 : WorkspaceMetrics.Chat.rowPadding)
        .frame(maxWidth: .infinity, minHeight: compact ? 52 : WorkspaceMetrics.Chat.rowMinHeight, alignment: .leading)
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


/// Показывает фото собеседника или инициалы, если фото недоступно.
struct WorkspaceCatalogAvatar: View {
    let title: String
    var userID: String? = nil
    private let initialsSize: CGFloat?
    @Environment(\.workspaceAvatarSource) private var source
    @State private var photo: Photo?

    /// Ключ не позволяет показать фото предыдущего входа или сотрудника.
    private struct Key: Hashable {
        let scope: WorkspaceSignedInScope.ID
        let userID: String
    }

    /// Последнее изображение вместе с адресом его подписки.
    private struct Photo {
        let key: Key
        let image: UIImage
    }

    /// Связывает имя для заглушки с необязательным UUID сотрудника.
    init(title: String, userID: String? = nil, initialsSize: CGFloat? = nil) {
        self.title = title
        self.userID = userID
        self.initialsSize = initialsSize
    }

    /// Рисует запасной аватар для строк каталога и боковой панели.
    var body: some View {
        let key = source.flatMap { source in userID.map { Key(scope: source.scopeID, userID: $0) } }
        Circle()
            .fill(WorkspaceColors.Chat.rowFill)
            .overlay {
                if let photo, photo.key == key {
                    Image(uiImage: photo.image)
                        .resizable()
                        .scaledToFill()
                        .clipShape(Circle())
                } else if initials.isEmpty {
                    Image(systemName: "person.fill")
                        .font(.system(size: initialsSize ?? 14))
                        .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                } else {
                    Text(verbatim: initials)
                        .font(initialsSize.map { .system(size: $0, weight: .semibold) } ?? WorkspaceType.label)
                        .lineLimit(1)
                        .minimumScaleFactor(0.5)
                        .foregroundStyle(WorkspaceColors.Chat.secondaryText)
                }
            }
            .accessibilityHidden(true)
            .task(id: key) {
                photo = nil
                guard let key, let source else { return }
                do {
                    let subscription = try await source.subscribe(key.userID)
                    defer { subscription.close() }
                    await withTaskCancellationHandler {
                        while !Task.isCancelled, let update = await subscription.next() {
                            guard !Task.isCancelled else { return }
                            switch update {
                            case let .ready(bytes):
                                photo = UIImage(data: bytes).map { Photo(key: key, image: $0) }
                            case .missing, .sessionEnded:
                                photo = nil
                            }
                        }
                    } onCancel: {
                        subscription.close()
                    }
                } catch {
                    // При ошибке остаются инициалы.
                }
            }
    }

    /// Берёт первые буквы первых двух частей имени.
    private var initials: String {
        title.split(whereSeparator: \.isWhitespace).prefix(2).compactMap(\.first).map(String.init).joined().uppercased()
    }
}


/// Привязывает подписку на фото к одному подтверждённому входу.
struct WorkspaceAvatarSource: Sendable {
    let scopeID: WorkspaceSignedInScope.ID
    let subscribe: @Sendable (String) async throws -> WorkspaceAvatarSubscription

    /// Использует общий кэш Core для выбранного аккаунта.
    static func live(auth: MobileAuth, owner: OwnerContext, scopeID: WorkspaceSignedInScope.ID) -> Self {
        Self(scopeID: scopeID, subscribe: { userID in
            let subscription = try await auth.subscribeToAvatar(owner: owner, generation: scopeID.generation, userId: userID)
            return WorkspaceAvatarSubscription(
                next: { await subscription.next() },
                close: { subscription.close() }
            )
        })
    }
}

/// Одинаковый интерфейс для подписки Core и визуальной фикстуры.
struct WorkspaceAvatarSubscription: Sendable {
    let next: @Sendable () async -> MobileAvatar?
    let close: @Sendable () -> Void
}

extension EnvironmentValues {
    @Entry var workspaceAvatarSource: WorkspaceAvatarSource? = nil
}
