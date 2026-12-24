//! Связывает мобильные приложения с общим ядром. Здесь проверка адреса, вход, список чатов и личная переписка через UniFFI.

mod activity;
mod avatar;
mod calendar;
mod catalog;
#[cfg(target_os = "ios")]
mod chat_keys;
mod direct_chat;
mod encrypted_creation;
mod folders;
mod history;
mod incoming_links;
#[cfg(target_os = "ios")]
mod keychain;
mod login;
#[cfg(test)]
mod login_storage;
mod mail;
mod mail_compose;
mod mail_extended;
mod mobile_auth;
mod organization;
mod own_profile;
mod profile;
mod profile_runtime;
mod push_registration;
mod session;

pub use activity::{MobileMention, MobileMentionError, MobileMentionPage};
pub use avatar::{MobileAvatar, MobileAvatarSubscription};
pub use calendar::{
    MobileCalendarError, MobileCalendarEvent, MobileCalendarEventRef, MobileCalendarRow,
};
pub use catalog::{
    MobileChatList, MobileChatListStatus, MobileChatListSubscription, MobileChatRow,
};
pub use direct_chat::{MobileCreatedChannel, MobileDirectChatError, MobileDirectChatPeer};
pub use encrypted_creation::MobilePendingEncryptedChannel;
pub use folders::{
    MobileFolder, MobileFolderRow, MobileFolderRowKind, MobileFolderSnapshot, MobileFolderStatus,
    MobileFolderSubscription, MobileFolderTopic, MobileTopicNotificationMode,
};
pub use history::protected_chat::{
    MobileChatKey, MobileChatKeyRequest, MobileChatKeyRequestStatus, MobileProtectedChatInfo,
};
pub use history::{
    MobileAttachmentDimensions, MobileAttachmentError, MobileAttachmentUpload,
    MobileAttachmentUploadSnapshot, MobileAttachmentUploadStatus, MobileComposerAvailability,
    MobileFileGalleryItem, MobileFileGalleryPage, MobileForwardCard, MobileForwardChat,
    MobileForwardTopic, MobileHistoryDelivery, MobileHistoryDirection, MobileHistoryError,
    MobileHistoryOlder, MobileHistoryRow, MobileHistorySnapshot, MobileHistoryStatus,
    MobileHistorySubscription, MobileKeyCapabilities, MobileMessageProtection,
    MobileMessageReaction, MobileQuoteHeader, MobileReactionToggle, MobileReceivedAttachment,
    MobileReceivedAttachmentError, MobileReceivedAttachmentKind, MobileReceivedAttachmentLease,
    MobileTextDraft, MobileTextDraftVersion, mobile_attachment_max_bytes,
};
pub use incoming_links::MobileWorkspaceTopicLink;
pub use login::{LoginAttempt, LoginError, LoginProject, OwnerContext};
pub use mail::{
    MobileMailCursor, MobileMailError, MobileMailInbox, MobileMailMessage, MobileMailMessageRef,
    MobileMailPage, MobileMailRow,
};
pub use mail_compose::{
    MobileComposeDraftPage, MobileDraftCursor, MobileDraftPage, MobileMailComposeDraft,
    MobileMailComposeFields, MobileMailDraft, MobileMailFields, MobileMailReplyMode,
    MobileMailSender, MobileOutgoingCursor, MobileOutgoingMail, MobileOutgoingPage,
};
pub use mail_extended::*;
pub use mobile_auth::MobileAuth;
pub use organization::{OrganizationCheckError, OrganizationSettings, check_organization};
pub use own_profile::{MobileOwnIdentity, MobileOwnProfile, MobileProfilePresence};
pub use push_registration::{
    MobileApnsEnvironment, MobilePushDelivery, MobilePushRegistrationError,
    MobilePushRegistrationStatus,
};
pub use session::{SessionError, SessionSnapshot, SessionStatus, SessionSubscription};

use workspace_core::{auth::IamClient, iam_http::WorkspaceIamHttp};

uniffi::setup_scaffolding!();

/// Проверяет строку каталога тем же правилом, что Desktop.
#[uniffi::export]
pub fn mobile_catalog_matches(query: String, text: String) -> bool {
    let query = workspace_core::messenger::search::normalize_query(&query);
    !query.is_empty() && workspace_core::messenger::search::matches(&query, &text)
}

/// Эмодзи из общего каталога реакций.
#[derive(uniffi::Record)]
pub struct MobileReactionEmoji {
    pub id: String,    // Каноническое имя, используемое сервером.
    pub glyph: String, // Символ для отображения в выборе.
}

/// Передаёт мобильному интерфейсу тот же каталог, что использует Core.
#[uniffi::export]
pub fn mobile_reaction_catalog() -> Vec<MobileReactionEmoji> {
    workspace_core::messenger::quick_reactions::reaction_catalog()
        .into_iter()
        .map(|(id, glyph)| MobileReactionEmoji {
            id: id.into(),
            glyph: glyph.into(),
        })
        .collect()
}

/// Нормализует имя реакции и возвращает символ из общего каталога.
#[uniffi::export]
pub fn mobile_reaction_emoji(value: String) -> MobileReactionEmoji {
    use workspace_core::messenger::quick_reactions::{canonical_reaction_name, reaction_glyph};
    MobileReactionEmoji {
        id: canonical_reaction_name(&value).into_owned(),
        glyph: reaction_glyph(&value).into_owned(),
    }
}

/// Результат локальной проверки адреса для Swift и Kotlin.
#[derive(uniffi::Enum, Debug, PartialEq, Eq)]
pub enum ServerAddress {
    Valid { origin: String }, // Нормализованный адрес сервера, который вернул IAM.
    InvalidServer,            // Адрес не прошёл проверку ядра.
}

/// Использует ту же проверку, что и вход в Desktop. Запрос к серверу не отправляется.
#[uniffi::export]
pub fn normalize_server(address: String) -> ServerAddress {
    match WorkspaceIamHttp::new().normalize_server(&address) {
        Ok(origin) => ServerAddress::Valid { origin },
        Err(_) => ServerAddress::InvalidServer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сверяет оба варианта мобильного ответа с контрактом входа.
    #[test]
    fn exposes_normalized_origin_and_invalid_server() {
        assert_eq!(
            normalize_server("demo.example".into()),
            ServerAddress::Valid {
                origin: "https://demo.example".into()
            }
        );
        assert_eq!(
            normalize_server("http://demo.example".into()),
            ServerAddress::InvalidServer
        );
    }
}

/// Строит ссылку пользователя тем же кодом, который использует редактор Desktop.
#[uniffi::export]
pub fn mobile_user_mention(name: String, user_id: String) -> Option<String> {
    use workspace_core::messenger::references::{
        WorkspaceReferenceTarget, build_workspace_reference_markdown,
    };
    let user_id = uuid::Uuid::parse_str(&user_id).ok()?;
    if user_id.is_nil() {
        return None;
    }
    build_workspace_reference_markdown(
        &name,
        &WorkspaceReferenceTarget::User {
            user_id,
            silent: false,
        },
    )
}
