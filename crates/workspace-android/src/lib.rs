//! Связывает Android с общим ядром Workspace. Здесь подключены организация, профиль и рабочие разделы.

mod attachments;
mod calendar;
mod calendar_write;
mod chat_catalog;
mod chat_conversation;
mod chat_creation;
mod chat_formatting;
mod incoming_links;
mod login;
mod mail;
mod mail_attachment_route;
mod mail_attachments;
mod mail_compose;
mod mail_recovery;
mod organization;
mod own_profile;
mod profile;
mod profile_runtime;
mod protected_chat;
mod secret_store;
mod sections;
mod session;
#[cfg(target_os = "android")]
mod tls;

use workspace_core::{auth::IamClient, iam_http::WorkspaceIamHttp};

pub use attachments::{
    AttachmentError, AttachmentStaging, AttachmentStagingKind, WorkspaceAttachmentInfo,
    WorkspaceAttachmentPreview, WorkspaceAttachmentReader,
};
pub use calendar::CalendarDayEntry;
pub use calendar_write::WritableCalendarEntry;
pub use chat_catalog::{
    ChatCatalogEntry, ChatCatalogSnapshot, ChatCatalogStatus, ChatCatalogSubscription,
    ChatFolderEntry, ChatTopicEntry,
};
pub use chat_conversation::{
    AndroidWorkspaceCallMedia, ChatConversation, ChatConversationSnapshot, ChatMessageDelivery,
    ChatMessageEntry, ChatPoll, ChatPollChoice, ChatPollQuestion, ChatPollVoter,
    ChatPollVotersPage, ChatPreparedPoll, ChatQuoteEntry, ChatReaction, ChatReactionOption,
    ChatReactionToggle, ChatStickerCategory, ChatStickerEntry, ChatStickerImage, ChatStickerPage,
    ChatStickerQuery, ChatTextDraft, ChatUnreadAnchor, ChatUploadedAttachment, WorkspaceCallEntry,
    WorkspaceCallError, WorkspaceCallSession, WorkspaceCallStatus, chat_default_quick_reactions,
    chat_quick_reactions,
};
pub use chat_creation::{DirectChatPeer, chat_catalog_matches};
pub use chat_formatting::{
    ChatFormattedSelection, ChatStyleSpan, ChatStyledText, ChatTextStyle, format_chat_selection,
    render_chat_formatting,
};
pub use incoming_links::WorkspaceTopicLink;
pub use login::{LoginAttempt, LoginError, LoginProject};
pub use mail::{
    MailDelivery, MailFolderEntry, MailFolderPage, MailMessageContent, MailMessageEntry,
    MailPageCursor,
};
pub use mail_attachment_route::{MailAttachmentRoute, MailInlineRaster, MailRichDocument};
pub use mail_compose::{MailComposeFields, MailDraftReference, MailReplyMode, MailSenderEntry};
pub use mail_recovery::{
    MailDraftMailboxEntry, PendingMailSend, SavedMailDraft, SavedMailDraftCursor,
    SavedMailDraftPage, SavedMailDraftRow,
};
pub use organization::{OrganizationCheckError, OrganizationSettings, check_organization};
pub use own_profile::{OwnIdentity, OwnProfileDetails, OwnProfilePresence};
pub use profile::push::{AndroidPushDelivery, AndroidPushError, AndroidPushRegistration};
pub use profile::{WorkspaceProfile, open_profile};
pub use secret_store::{AndroidSecretStore, SecretStoreError};
pub use sections::{SectionReadError, SectionWriteError};
pub use session::{
    OwnerContext, SessionError, SessionSnapshot, SessionStatus, SessionSubscription,
};

uniffi::setup_scaffolding!();

/// Причина, по которой ядро не смогло нормализовать адрес организации.
#[derive(Debug, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ServerAddressError {
    #[error("invalid Workspace server address")]
    InvalidServer, // Адрес не соответствует правилам Workspace.
}

/// Возвращает нормализованный HTTPS-адрес организации без сетевого запроса.
#[uniffi::export]
pub fn normalize_server(address: String) -> Result<String, ServerAddressError> {
    WorkspaceIamHttp::new()
        .normalize_server(&address)
        .map_err(|_| ServerAddressError::InvalidServer)
}

#[cfg(test)]
mod tests {
    use super::{ServerAddressError, normalize_server};

    /// Проверяет, что Kotlin получит адрес с явно указанным HTTPS.
    #[test]
    fn normalizes_address_without_scheme() {
        assert_eq!(
            normalize_server("demo.example".to_owned()),
            Ok("https://demo.example".to_owned())
        );
    }

    /// Проверяет, что открытый HTTP превращается в типизированную ошибку адаптера.
    #[test]
    fn reports_invalid_server_for_http_address() {
        assert_eq!(
            normalize_server("http://demo.example".to_owned()),
            Err(ServerAddressError::InvalidServer)
        );
    }
}
