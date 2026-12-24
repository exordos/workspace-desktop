//! Передаёт Kotlin папки, страницы и подготовленный текст письма из MailClient.

use std::{num::NonZeroU32, sync::Arc};

use workspace_core::{
    context::SessionGeneration,
    mail::{
        DeliveryStatus, Folder, FolderKind, MailError, MessageDetails, MessagePageMarker,
        MessageQuery, MessageScope, MessageSummary,
    },
};

use crate::{
    profile::WorkspaceProfile,
    sections::{SectionReadError, parse_resource},
    session::OwnerContext,
};

mod actions;
pub(crate) mod mailbox_connection;

const PAGE_SIZE: NonZeroU32 = NonZeroU32::new(50).unwrap();

/// Почтовая папка, доступная выбранному аккаунту.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct MailFolderEntry {
    pub id: String,                 // UUID папки.
    pub mailbox_id: Option<String>, // UUID внешнего ящика. None для папки Workspace.
    pub title: String,              // Название папки по данным сервера.
    pub inbox: bool,                // Сервер отнёс папку к входящим.
    pub kind: MailFolderKind,       // Назначение папки для действий и навигации.
    pub unread_count: u64,          // Количество непрочитанных писем.
}

/// Назначение физической папки, подтверждённое сервером.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum MailFolderKind {
    Archive, // Архив.
    Custom,  // Папка пользователя.
    Drafts,  // Черновики.
    Inbox,   // Входящие.
    Sent,    // Отправленные.
    Spam,    // Спам.
    Trash,   // Корзина.
    Unknown, // Сервер вернул неизвестное назначение.
}

/// Сводка строки страницы без тела письма.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct MailMessageEntry {
    pub id: String,                 // UUID письма.
    pub folder_id: String,          // UUID папки на момент чтения.
    pub mailbox_id: Option<String>, // Внешний ящик. None для письма Workspace.
    pub sender: String,             // Адрес отправителя.
    pub subject: String,            // Тема письма, может быть пустой.
    pub preview: String,            // Краткий текст письма.
    pub sent_at: Option<String>,    // Время отправки RFC3339, если известно.
    pub created_at: String,         // Время создания RFC3339.
    pub unread: bool,               // Сервер ещё не отметил письмо прочитанным.
    pub starred: bool,              // Письмо отмечено звёздочкой.
    pub attachment_count: u64,      // Количество вложений, перечисленных сервером.
    pub delivery: MailDelivery,     // Подтверждённое состояние доставки.
}

/// Различает принятый запрос отправки и итог доставки письма.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum MailDelivery {
    Draft,    // Письмо хранится в черновиках.
    Queued,   // Сервер принял письмо в очередь.
    Sent,     // Сервер подтвердил доставку через SMTP.
    Failed,   // Сервер сообщил о сбое доставки.
    Received, // Входящее письмо.
    Unknown,  // Сервер вернул неизвестный статус.
}

impl From<DeliveryStatus> for MailDelivery {
    /// Переносит подтверждённый итог, включая сбой доставки после принятия письма.
    fn from(delivery: DeliveryStatus) -> Self {
        match delivery {
            DeliveryStatus::Draft => Self::Draft,
            DeliveryStatus::Queued => Self::Queued,
            DeliveryStatus::Sent => Self::Sent,
            DeliveryStatus::Failed => Self::Failed,
            DeliveryStatus::Received => Self::Received,
            DeliveryStatus::Unknown => Self::Unknown,
        }
    }
}

/// Маркер, который Core связывает с исходной сессией, папкой и запросом.
#[derive(uniffi::Object)]
pub struct MailPageCursor(MessagePageMarker); // Непрозрачный для Kotlin маркер Core.

/// Страница писем и необязательный маркер продолжения.
#[derive(uniffi::Record)]
pub struct MailFolderPage {
    pub rows: Vec<MailMessageEntry>,       // Письма в порядке сервера.
    pub next: Option<Arc<MailPageCursor>>, // None на последней странице.
}

/// Содержимое открытого письма для показа обычным текстом.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct MailMessageContent {
    pub row: MailMessageEntry,     // Подтверждённое состояние письма.
    pub body: String,              // Подготовленный Core обычный текст.
    pub to_addresses: Vec<String>, // Основные получатели письма.
    pub cc_addresses: Vec<String>, // Получатели открытой копии.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Читает папки только для указанного владельца и поколения.
    pub async fn load_mail_folders(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<MailFolderEntry>, SectionReadError> {
        let services = self.services()?;
        let folders = services
            .mail
            .list_folders(&owner.into(), SessionGeneration(generation))
            .await?;
        self.services()?;
        Ok(folders.into_iter().map(folder_row).collect())
    }

    /// Читает заданную папку, продолжая только ту же выборку Core.
    pub async fn load_mail_folder(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        cursor: Option<Arc<MailPageCursor>>,
    ) -> Result<MailFolderPage, SectionReadError> {
        let services = self.services()?;
        let folder = parse_resource(&folder_id)?;
        let query = MessageQuery {
            scope: MessageScope::Folder(folder),
            read: None,
            starred: None,
        };
        let page = services
            .mail
            .list_messages(
                &owner.into(),
                SessionGeneration(generation),
                query,
                PAGE_SIZE,
                cursor.as_ref().map(|cursor| &cursor.0),
            )
            .await?;
        self.services()?;
        Ok(MailFolderPage {
            rows: page.messages.into_iter().map(message_row).collect(),
            next: page.next.map(|next| Arc::new(MailPageCursor(next))),
        })
    }

    /// Читает письмо и проверяет, что оно всё ещё находится в выбранной папке.
    pub async fn load_mail_message(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder_id: String,
        message_id: String,
    ) -> Result<MailMessageContent, SectionReadError> {
        let services = self.services()?;
        let folder = parse_resource(&folder_id)?;
        let message = parse_resource(&message_id)?;
        let details = services
            .mail
            .get_message(&owner.into(), SessionGeneration(generation), message)
            .await?;
        self.services()?;
        if details.summary.folder_id != folder {
            return Err(SectionReadError::NotFound);
        }
        Ok(details.into())
    }
}

impl From<MessageDetails> for MailMessageContent {
    /// Переносит уже подготовленный Core текст и реквизиты письма.
    fn from(details: MessageDetails) -> Self {
        let to_addresses = details.summary.to_addresses.clone();
        Self {
            row: message_row(details.summary),
            body: details.body,
            to_addresses,
            cc_addresses: details.cc_addresses,
        }
    }
}

impl From<MailError> for SectionReadError {
    /// Переносит классы ошибок чтения почты на мобильную границу.
    fn from(error: MailError) -> Self {
        match error {
            MailError::Auth(error) => error.into(),
            MailError::Unauthorized | MailError::Forbidden => Self::Denied,
            MailError::NotFound => Self::NotFound,
            MailError::Validation | MailError::InvalidPageMarker => Self::InvalidInput,
            _ => Self::Unavailable,
        }
    }
}

/// Переносит папку, не раскрывая настройки внешнего подключения.
fn folder_row(folder: Folder) -> MailFolderEntry {
    MailFolderEntry {
        id: folder.id.to_string(),
        mailbox_id: folder.mailbox_id.map(|id| id.to_string()),
        title: folder.name,
        inbox: folder.kind == FolderKind::Inbox,
        kind: match folder.kind {
            FolderKind::Archive => MailFolderKind::Archive,
            FolderKind::Custom => MailFolderKind::Custom,
            FolderKind::Drafts => MailFolderKind::Drafts,
            FolderKind::Inbox => MailFolderKind::Inbox,
            FolderKind::Sent => MailFolderKind::Sent,
            FolderKind::Spam => MailFolderKind::Spam,
            FolderKind::Trash => MailFolderKind::Trash,
            FolderKind::Unknown => MailFolderKind::Unknown,
        },
        unread_count: folder.unread_count,
    }
}

/// Переносит сводку письма без HTML и ссылок на удалённые ресурсы.
fn message_row(message: MessageSummary) -> MailMessageEntry {
    MailMessageEntry {
        id: message.id.to_string(),
        folder_id: message.folder_id.to_string(),
        mailbox_id: message.mailbox_id.map(|id| id.to_string()),
        sender: message.from_address,
        subject: message.subject,
        preview: message.preview,
        sent_at: message.sent_at,
        created_at: message.created_at,
        unread: !message.read,
        starred: message.starred,
        attachment_count: message.attachment_urns.len() as u64,
        delivery: message.delivery_status.into(),
    }
}
