//! Передаёт каталог, команды писем и файлы Core в Swift.
//! Сначала описывает данные интерфейса, затем проверяет область операций.

use crate::mail::{
    self, InboxScope, MailSession, MobileMailError, MobileMailMessageRef, MobileMailPage,
};
use std::sync::Arc;
use uuid::Uuid;
use workspace_core::mail::{
    Folder, FolderKind, MailAttachment, MailClient, Mailbox, MailboxEndpoint, MailboxStatus,
    MailboxTls, MessageAction, MessageQuery, MessageScope,
};

/// Каталог физических папок и подключений владельца.
#[derive(uniffi::Record)]
pub struct MobileMailCatalog {
    pub mailboxes: Vec<MobileMailbox>,  // Подключения владельца.
    pub folders: Vec<MobileMailFolder>, // Физические папки.
}
/// Подключение почты для списка.
#[derive(uniffi::Record)]
pub struct MobileMailbox {
    pub id: String,                  // UUID подключения.
    pub address: Option<String>,     // Адрес, если известен.
    pub status: MobileMailboxStatus, // Состояние синхронизации.
    pub disabled: bool,              // Отключено ли подключение.
}
/// Состояние подключения.
#[derive(uniffi::Enum)]
pub enum MobileMailboxStatus {
    New,     // Создано.
    Syncing, // Синхронизируется.
    Active,  // Готово.
    Error,   // Ошибка сервера.
    Unknown, // Неизвестный статус.
}
impl From<Mailbox> for MobileMailbox {
    /// Переводит подключение для списка.
    fn from(m: Mailbox) -> Self {
        Self {
            id: m.id.to_string(),
            address: m.address,
            disabled: m.disabled,
            status: match m.status {
                MailboxStatus::New => MobileMailboxStatus::New,
                MailboxStatus::Syncing => MobileMailboxStatus::Syncing,
                MailboxStatus::Active => MobileMailboxStatus::Active,
                MailboxStatus::Error => MobileMailboxStatus::Error,
                MailboxStatus::Unknown => MobileMailboxStatus::Unknown,
            },
        }
    }
}
/// Назначение физической папки.
#[derive(uniffi::Enum)]
pub enum MobileMailFolderKind {
    Archive, // Архив.
    Custom,  // Пользовательская папка.
    Drafts,  // Черновики.
    Inbox,   // Входящие.
    Sent,    // Отправленные.
    Spam,    // Спам.
    Trash,   // Корзина.
    Unknown, // Неизвестный вид.
}
/// Физическая папка каталога.
#[derive(uniffi::Record)]
pub struct MobileMailFolder {
    pub id: String,                 // UUID папки.
    pub mailbox: Option<String>,    // UUID внешнего ящика, если есть.
    pub name: String,               // Название папки.
    pub kind: MobileMailFolderKind, // Назначение папки.
    pub unread_count: u64,          // Число непрочитанных.
}
impl From<Folder> for MobileMailFolder {
    /// Переводит папку для каталога.
    fn from(f: Folder) -> Self {
        Self {
            id: f.id.to_string(),
            mailbox: f.mailbox_id.map(|x| x.to_string()),
            name: f.name,
            unread_count: f.unread_count,
            kind: match f.kind {
                FolderKind::Archive => MobileMailFolderKind::Archive,
                FolderKind::Custom => MobileMailFolderKind::Custom,
                FolderKind::Drafts => MobileMailFolderKind::Drafts,
                FolderKind::Inbox => MobileMailFolderKind::Inbox,
                FolderKind::Sent => MobileMailFolderKind::Sent,
                FolderKind::Spam => MobileMailFolderKind::Spam,
                FolderKind::Trash => MobileMailFolderKind::Trash,
                FolderKind::Unknown => MobileMailFolderKind::Unknown,
            },
        }
    }
}
/// Фильтр списка.
#[derive(uniffi::Enum)]
pub enum MobileMailFilter {
    All,     // Все письма.
    Starred, // Только избранные.
    Unread,  // Только непрочитанные.
}
/// Команда изменения письма.
#[derive(uniffi::Enum)]
pub enum MobileMailAction {
    Read,    // Отметить прочитанным.
    Unread,  // Отметить непрочитанным.
    Star,    // Добавить в избранное.
    Unstar,  // Убрать из избранного.
    Move,    // Перенести в указанную папку.
    Trash,   // Удалить в корзину.
    Restore, // Восстановить из корзины.
}
/// Способ защиты соединения с почтовым сервером.
#[derive(uniffi::Enum)]
pub enum MobileMailboxTls {
    Implicit, // TLS с первого пакета.
    StartTls, // TLS до передачи пароля.
}
/// Адрес сервера подключения.
#[derive(uniffi::Record)]
pub struct MobileMailboxEndpoint {
    pub host: String,          // Имя сервера.
    pub port: u16,             // Порт сервера.
    pub tls: MobileMailboxTls, // Способ шифрования.
}
impl From<MobileMailboxEndpoint> for MailboxEndpoint {
    /// Переводит настройки сервера в Core.
    fn from(e: MobileMailboxEndpoint) -> Self {
        Self {
            host: e.host,
            port: e.port,
            tls: match e.tls {
                MobileMailboxTls::Implicit => MailboxTls::Implicit,
                MobileMailboxTls::StartTls => MailboxTls::StartTls,
            },
        }
    }
}
/// Настройки подключения IMAP и SMTP.
#[derive(uniffi::Record)]
pub struct MobileMailboxConnection {
    pub id: String,                  // UUID исходной попытки.
    pub email: String,               // Адрес ящика.
    pub username: Option<String>,    // Логин или None для адреса.
    pub password: String,            // Пароль только для подключения.
    pub imap: MobileMailboxEndpoint, // Сервер получения.
    pub smtp: MobileMailboxEndpoint, // Сервер отправки.
}
/// Метаданные вложения письма.
#[derive(uniffi::Record)]
pub struct MobileMailAttachment {
    pub urn: String,          // Ссылка Workspace на файл.
    pub name: String,         // Имя файла.
    pub size_bytes: u64,      // Размер в байтах.
    pub content_type: String, // MIME-тип.
}
impl From<MailAttachment> for MobileMailAttachment {
    /// Переводит проверенные метаданные.
    fn from(a: MailAttachment) -> Self {
        Self {
            urn: a.urn,
            name: a.name,
            size_bytes: a.size_bytes,
            content_type: a.content_type,
        }
    }
}
/// Читает метаданные вложения текущего письма.
pub(super) async fn attachment(
    client: MailClient,
    session: &MailSession,
    urn: String,
) -> Result<MobileMailAttachment, MobileMailError> {
    Ok(client
        .attachment_metadata(&session.owner, session.generation, &urn)
        .await?
        .into())
}
/// Проверяет принадлежность письма и выполняет команду через Core.
pub(super) async fn change(
    client: MailClient,
    message: Arc<MobileMailMessageRef>,
    action: MobileMailAction,
    destination: Option<String>,
) -> Result<(), MobileMailError> {
    let s = &message.scope;
    let current = client
        .get_message(&s.session.owner, s.session.generation, message.id)
        .await?;
    if !s.contains(&current.summary) {
        return Err(MobileMailError::Conflict);
    }
    let action = match action {
        MobileMailAction::Read => MessageAction::Read(true),
        MobileMailAction::Unread => MessageAction::Read(false),
        MobileMailAction::Star => MessageAction::Star(true),
        MobileMailAction::Unstar => MessageAction::Star(false),
        MobileMailAction::Move => MessageAction::Move(crate::mail_compose::id(
            destination.as_deref().ok_or(MobileMailError::NotFound)?,
        )?),
        MobileMailAction::Trash => MessageAction::Trash(s.folder),
        MobileMailAction::Restore => MessageAction::Restore(s.folder),
    };
    client
        .change_message(&s.session.owner, s.session.generation, message.id, action)
        .await?;
    Ok(())
}
/// Загружает страницу выбранной папки с фильтром.
pub(super) async fn folder(
    client: MailClient,
    session: MailSession,
    id: Uuid,
    filter: MobileMailFilter,
) -> Result<MobileMailPage, MobileMailError> {
    let folder = client
        .get_folder(&session.owner, session.generation, id)
        .await?;
    let query = MessageQuery {
        scope: MessageScope::Folder(id),
        read: matches!(filter, MobileMailFilter::Unread).then_some(false),
        starred: matches!(filter, MobileMailFilter::Starred).then_some(true),
    };
    let scope = InboxScope {
        session,
        folder: id,
        mailbox: folder.mailbox_id,
    };
    mail::load_query(&client, &scope, query, None).await
}
/// Загружает фильтр всего ящика с отдельными ссылками на физические папки строк.
pub(super) async fn mailbox(
    client: MailClient,
    session: MailSession,
    id: Uuid,
    filter: MobileMailFilter,
) -> Result<MobileMailPage, MobileMailError> {
    let query = MessageQuery {
        scope: MessageScope::Mailbox(id),
        read: matches!(filter, MobileMailFilter::Unread).then_some(false),
        starred: matches!(filter, MobileMailFilter::Starred).then_some(true),
    };
    let scope = InboxScope {
        session,
        folder: Uuid::nil(),
        mailbox: Some(id),
    };
    mail::load_query(&client, &scope, query, None).await
}
/// Скачивает только файл из подтверждённого письма.
pub(super) async fn download(
    client: MailClient,
    message: Arc<MobileMailMessageRef>,
    urn: String,
) -> Result<Vec<u8>, MobileMailError> {
    let s = &message.scope;
    let current = client
        .get_message(&s.session.owner, s.session.generation, message.id)
        .await?;
    if !s.contains(&current.summary) || !current.summary.attachment_urns.contains(&urn) {
        return Err(MobileMailError::Denied);
    }
    let attachment = client
        .attachment_metadata(&s.session.owner, s.session.generation, &urn)
        .await?;
    Ok(client
        .download_attachment(&s.session.owner, s.session.generation, &attachment)
        .await?
        .bytes()
        .to_vec())
}
