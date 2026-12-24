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
    pub initial_folder: Option<String>, // Предпочтительная входящая папка для открытия.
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
    pub available: bool,      // False, если метаданные файла недоступны.
}
impl From<MailAttachment> for MobileMailAttachment {
    /// Переводит проверенные метаданные.
    fn from(a: MailAttachment) -> Self {
        Self {
            urn: a.urn,
            name: a.name,
            size_bytes: a.size_bytes,
            content_type: a.content_type,
            available: true,
        }
    }
}
/// Читает метаданные вложения текущего письма.
pub(super) async fn attachment(
    client: MailClient,
    session: &MailSession,
    urn: String,
) -> Result<MobileMailAttachment, MobileMailError> {
    match client
        .attachment_metadata(&session.owner, session.generation, &urn)
        .await
    {
        Ok(attachment) => Ok(attachment.into()),
        // Ошибка входа относится ко всему письму и не должна скрываться.
        Err(error @ workspace_core::mail::MailError::Auth(_)) => Err(error.into()),
        // Отдельный файл мог исчезнуть или стать недоступным после чтения письма.
        Err(_) => Ok(MobileMailAttachment {
            urn,
            name: String::new(),
            size_bytes: 0,
            content_type: String::new(),
            available: false,
        }),
    }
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

/// Ресурс, изменившийся в журнале почты.
#[derive(uniffi::Enum)]
pub enum MobileMailResource {
    Mailbox, // Подключение.
    Folder,  // Физическая папка.
    Message, // Письмо.
    Draft,   // Черновик.
    Reset,   // Подписчик пропустил события, нужно перечитать выборку.
}
/// Вид изменения почтового ресурса.
#[derive(uniffi::Enum)]
pub enum MobileMailChangeKind {
    Created, // Ресурс появился.
    Updated, // Ресурс изменился.
    Deleted, // Ресурс удалён.
}
/// Сигнал перечитать данные почты из общего журнала.
#[derive(uniffi::Record)]
pub struct MobileMailChange {
    pub resource: MobileMailResource, // Вид ресурса или сброс после пропуска событий.
    pub kind: MobileMailChangeKind,   // Вид изменения.
    pub id: String,                   // UUID ресурса, пустой при сбросе.
    pub folder: Option<String>,       // Текущая папка, если известна.
    pub mailbox: Option<String>,      // Ящик, если известен.
}
impl From<workspace_core::mail::MailChange> for MobileMailChange {
    /// Переводит проверенное событие Core без содержимого письма.
    fn from(change: workspace_core::mail::MailChange) -> Self {
        use workspace_core::mail::{MailChangeKind as Kind, MailResource as Resource};
        Self {
            resource: match change.resource {
                Resource::Mailbox => MobileMailResource::Mailbox,
                Resource::Folder => MobileMailResource::Folder,
                Resource::Message => MobileMailResource::Message,
                Resource::Draft => MobileMailResource::Draft,
            },
            kind: match change.kind {
                Kind::Created => MobileMailChangeKind::Created,
                Kind::Updated => MobileMailChangeKind::Updated,
                Kind::Deleted => MobileMailChangeKind::Deleted,
            },
            id: change.id.to_string(),
            folder: change.folder_id.map(|x| x.to_string()),
            mailbox: change.mailbox_id.map(|x| x.to_string()),
        }
    }
}

/// Подписка экрана на существующий поток синхронизации профиля.
#[derive(uniffi::Object)]
pub struct MobileMailSubscription {
    auth: workspace_core::auth::Auth, // Проверяет исходный вход перед выдачей события.
    session: MailSession,             // Владелец и поколение экрана.
    receiver:
        tokio::sync::Mutex<tokio::sync::broadcast::Receiver<workspace_core::sync::SyncUpdate>>, // Общий журнал.
    stop: tokio::sync::watch::Sender<bool>, // Закрывает ожидание при уходе с экрана.
}

impl MobileMailSubscription {
    /// Создаёт подписку на уже работающий поток синхронизации.
    pub(crate) fn new(
        auth: workspace_core::auth::Auth,
        session: MailSession,
        receiver: tokio::sync::broadcast::Receiver<workspace_core::sync::SyncUpdate>,
        stop: tokio::sync::watch::Sender<bool>,
    ) -> Self {
        Self {
            auth,
            session,
            receiver: tokio::sync::Mutex::new(receiver),
            stop,
        }
    }
    /// Проверяет, что выбранный вход всё ещё подтверждён.
    fn active(&self) -> bool {
        self.auth
            .with_confirmed_generation(&self.session.owner, self.session.generation, || ())
            .is_ok()
    }
}

#[uniffi::export]
impl MobileMailSubscription {
    /// Ждёт следующее событие этого входа. None означает завершение подписки.
    pub async fn next(&self) -> Result<Option<MobileMailChange>, MobileMailError> {
        use futures::StreamExt;
        use tokio::sync::broadcast::error::RecvError;
        use workspace_core::sync::SyncChange;
        let mut stop = self.stop.subscribe();
        let mut sessions = std::pin::pin!(self.auth.subscribe());
        let mut receiver = self.receiver.lock().await;
        loop {
            if *stop.borrow() || !self.active() {
                return Ok(None);
            }
            tokio::select! {
                biased;
                _ = stop.changed() => return Ok(None),
                event = sessions.next() => {
                    if event.is_none() || !self.active() { return Ok(None); }
                }
                event = receiver.recv() => {
                    if !self.active() { return Ok(None); }
                    match event {
                        Ok(update) if update.context == self.session.owner && update.generation == self.session.generation => {
                            if let SyncChange::MailChanged(change) = update.change { return Ok(Some(change.into())); }
                        }
                        Err(RecvError::Lagged(_)) => return Ok(Some(MobileMailChange {
                            resource: MobileMailResource::Reset, kind: MobileMailChangeKind::Updated,
                            id: String::new(), folder: None, mailbox: None,
                        })),
                        Err(RecvError::Closed) => return Ok(None),
                        _ => {}
                    }
                }
            }
        }
    }
    /// Прерывает ожидание события при закрытии экрана.
    pub fn close(&self) {
        self.stop.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    //! Проверяет границы подписки на общий журнал почты.
    use super::*;
    use crate::session::tests::{auth_for_server, sign_in};
    use workspace_core::{
        context::SessionGeneration,
        mail::{MailChange, MailChangeKind, MailResource},
        sync::{SyncChange, SyncUpdate},
    };

    /// Чужие события пропускаются, закрытие завершает ожидание.
    #[tokio::test]
    async fn subscription_filters_owner_and_closes() {
        let auth = auth_for_server(None);
        let owner = sign_in(&auth, "alice");
        let other = sign_in(&auth, "boris");
        let generation = auth
            .snapshot()
            .iter()
            .find(|row| row.context == owner)
            .unwrap()
            .generation;
        let session = MailSession {
            owner: owner.clone(),
            generation,
            profile: Arc::new(()),
        };
        let (sender, receiver) = tokio::sync::broadcast::channel(8);
        let (stop, _) = tokio::sync::watch::channel(false);
        let subscription = MobileMailSubscription::new(auth, session, receiver, stop);
        let id = Uuid::new_v4();
        let change = MailChange {
            resource: MailResource::Message,
            id,
            kind: MailChangeKind::Updated,
            folder_id: None,
            mailbox_id: None,
        };
        sender
            .send(SyncUpdate {
                context: other,
                generation: SessionGeneration(generation.0),
                change: SyncChange::MailChanged(change),
            })
            .unwrap();
        sender
            .send(SyncUpdate {
                context: owner,
                generation,
                change: SyncChange::MailChanged(change),
            })
            .unwrap();
        assert_eq!(
            subscription.next().await.unwrap().unwrap().id,
            id.to_string()
        );
        subscription.close();
        assert!(subscription.next().await.unwrap().is_none());
    }
}
