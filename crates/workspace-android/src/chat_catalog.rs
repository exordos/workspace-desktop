//! Передаёт Kotlin общий каталог чатов, привязанный к подтверждённому входу.

pub(crate) mod details;

use std::sync::Arc;

use futures::StreamExt;
use tokio::sync::{Mutex, watch};
use uuid::Uuid;
use workspace_core::{
    bootstrap::{ChatList, ChatListStatus, ChatLists},
    context::{OwnerContext as CoreOwner, SessionGeneration},
    messenger::{
        FolderSnapshot,
        catalog::{Chat, Topic},
        folders::FolderError,
    },
    runtime::SourceError,
};

use crate::{
    profile::{ProfileServices, WorkspaceProfile},
    sections::SectionReadError,
    session::OwnerContext,
};

/// Тема канала, доступная по данным текущего каталога.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatTopicEntry {
    pub id: String,                        // UUID темы.
    pub title: String,                     // Название темы в каталоге.
    pub unread_count: Option<u64>,         // Серверное число непрочитанных, если опубликовано.
    pub active_unread_count: Option<u64>,  // Серверное число непрочитанных с уведомлениями.
    pub passive_unread_count: Option<u64>, // Остальное серверное непрочитанное.
    pub is_done: bool,                     // Сервер отметил тему завершённой.
    pub is_default: bool,                  // Сервер выбрал тему по умолчанию в канале.
    pub color: Option<u32>,                // RGB темы, если сервер передал допустимое значение.
    pub notification_mode: Option<String>, // Подтверждённый режим уведомлений темы.
    pub preview: Option<String>,           // Обычное превью точного последнего сообщения этой темы.
    pub preview_author: Option<String>,    // Имя другого автора из того же подтверждённого превью.
    pub preview_author_id: Option<String>, // UUID автора, если источник его передал.
    pub preview_author_is_own: bool,       // Автор совпал с текущим пользователем.
    pub last_message_at: Option<String>,   // Серверное время того же сообщения в UTC.
}

/// Личный чат или канал, доступный выбранному входу.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatCatalogEntry {
    pub id: String,                        // UUID разговора.
    pub title: String,                     // Название из общего каталога.
    pub direct: bool,                      // Признак личного разговора.
    pub forward_target_available: bool, // Core подтвердил обычный разговор для выбора назначения.
    pub encrypted: bool,                // Сервер подтвердил режим защищённого разговора.
    pub unread_count: Option<u64>,      // Серверное число непрочитанных, если опубликовано.
    pub color: Option<u32>,             // RGB канала, если сервер передал допустимое значение.
    pub notification_mode: Option<String>, // Подтверждённый режим уведомлений канала.
    pub avatar_revision: Option<String>, // Метка точного фото, доступного в снимке этой подписки.
    pub topics: Vec<ChatTopicEntry>,    // Темы канала из того же снимка.
}

/// Подтверждённая папка разговоров текущего входа.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatFolderEntry {
    pub id: String,                // UUID папки. Нулевой UUID обозначает все чаты.
    pub title: String,             // Название папки по данным сервера.
    pub unread_count: Option<u32>, // Прочитанный счётчик активного непрочитанного.
    pub stream_ids: Vec<String>,   // UUID доступных разговоров в порядке Core.
}

/// Стадия обновления каталога в текущем входе.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ChatCatalogStatus {
    Loading, // Ожидается ответ сервера.
    Ready,   // Сервер подтвердил свежий снимок.
    Failed,  // Обновление не удалось и доступен повтор.
}

/// Снимок каталога одного владельца и поколения.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatCatalogSnapshot {
    pub owner: OwnerContext,                 // Аккаунт и проект текущего экрана.
    pub generation: u64,                     // Поколение, которому принадлежит снимок.
    pub status: ChatCatalogStatus,           // Стадия обновления каталога.
    pub rows: Option<Vec<ChatCatalogEntry>>, // None до получения первого снимка.
    pub folders: Option<Vec<ChatFolderEntry>>, // Подтверждённый состав папок, None до получения снимка.
    pub folder_refresh_failed: bool,           // Core не смог обновить папки и ждёт повтор.
}

/// Хранит читателя каталога и последний переданный снимок.
struct CatalogReader {
    lists: watch::Receiver<ChatLists>, // Списки, опубликованные Bootstrap.
    folder_changes: watch::Receiver<u64>, // Сигнал изменения снимка папок или каталога.
    previous: Option<ChatCatalogSnapshot>, // Не публикуем одинаковый снимок повторно.
}

/// Подписка Kotlin на каталог одного подтверждённого входа.
#[derive(uniffi::Object)]
pub struct ChatCatalogSubscription {
    profile: std::sync::Weak<ProfileServices>, // Подписка не удерживает закрытый профиль.
    owner: CoreOwner,                          // Аккаунт и проект текущего экрана.
    generation: SessionGeneration,             // Поколение исходного входа.
    unread_first: Option<bool>, // None сохраняет прежний порядок, Some включает сортировку.
    reader: Mutex<CatalogReader>, // Только один вызов читает снимок.
    closed: watch::Sender<bool>, // Отзывает подписку и будит читателя.
}

#[uniffi::export]
impl WorkspaceProfile {
    /// Подписывается на Core каталог при подтверждённом поколении.
    pub fn subscribe_to_chat_catalog(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Arc<ChatCatalogSubscription>, SectionReadError> {
        self.subscribe_to_catalog(owner, generation, None)
    }

    /// Подписывается на каталог с порядком, выбранным в настройках оформления.
    pub fn subscribe_to_ordered_chat_catalog(
        &self,
        owner: OwnerContext,
        generation: u64,
        unread_first: bool,
    ) -> Result<Arc<ChatCatalogSubscription>, SectionReadError> {
        self.subscribe_to_catalog(owner, generation, Some(unread_first))
    }

    /// Передаёт повтор в Bootstrap только для подтверждённого поколения.
    pub fn retry_chat_catalog(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<bool, SectionReadError> {
        let services = self.services()?;
        let owner: CoreOwner = owner.into();
        let generation = SessionGeneration(generation);
        Ok(services
            .auth
            .with_confirmed_generation(&owner, generation, || {
                services.catalog.retry(owner.clone(), generation)
            })?)
    }

    /// Запрашивает повтор общего обновления папок для этого владельца.
    pub fn retry_chat_folders(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SectionReadError> {
        let services = self.services()?;
        let folders = services.source.folders(services.storage.clone());
        folders.retry(&services.auth, &owner.into(), SessionGeneration(generation))?;
        Ok(())
    }
}

impl WorkspaceProfile {
    /// Создаёт подписку на точное поколение входа с выбранной проекцией порядка.
    fn subscribe_to_catalog(
        &self,
        owner: OwnerContext,
        generation: u64,
        unread_first: Option<bool>,
    ) -> Result<Arc<ChatCatalogSubscription>, SectionReadError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        services
            .auth
            .with_confirmed_generation(&owner, generation, || ())?;
        Ok(Arc::new(ChatCatalogSubscription {
            profile: Arc::downgrade(&services),
            owner,
            generation,
            unread_first,
            reader: Mutex::new(CatalogReader {
                lists: services.catalog.subscribe(),
                folder_changes: services
                    .source
                    .folders(services.storage.clone())
                    .subscribe(),
                previous: None,
            }),
            closed: watch::channel(false).0,
        }))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatCatalogSubscription {
    /// Загружает фото видимой строки. Закрытие списка отменяет ожидание и очищает результат.
    pub async fn load_avatar(&self, stream_id: String, avatar_revision: String) -> Option<Vec<u8>> {
        let stream_id = Uuid::parse_str(&stream_id).ok()?;
        let file_id = Uuid::parse_str(&avatar_revision).ok()?;
        let services = self.profile.upgrade()?;
        let mut closed = self.closed.subscribe();
        if *closed.borrow() {
            return None;
        }
        let result = tokio::select! {
            biased;
            _ = closed.changed() => return None,
            result = services.source.catalog_avatar(
                &services.sync, &self.owner, self.generation, stream_id, file_id,
            ) => result,
        };
        if *closed.borrow() { None } else { result }
    }

    /// Ждёт новый снимок или возвращает None при отзыве исходного входа.
    pub async fn next(&self) -> Option<ChatCatalogSnapshot> {
        let mut closed = self.closed.subscribe();
        let mut reader = self.reader.lock().await;
        let mut sessions = Box::pin(self.profile.upgrade()?.auth.subscribe());
        while !*closed.borrow() {
            let list = reader.lists.borrow_and_update().get(&self.owner).cloned();
            reader.folder_changes.borrow_and_update();
            let services = self.profile.upgrade()?;
            let (folder_data, failed) = {
                let owner = self.owner.clone();
                let generation = self.generation;
                let auth = services.auth.clone();
                let folders = services.source.folders(services.storage.clone());
                tokio::task::spawn_blocking(move || {
                    let result = folders.snapshot(&auth, &owner, generation);
                    let failed = folders.refresh_failed(&owner, generation) || result.is_err();
                    (result.ok(), failed)
                })
                .await
                .ok()?
            };
            if *closed.borrow() {
                return None;
            }
            let snapshot = services
                .auth
                .with_confirmed_generation(&self.owner, self.generation, || {
                    snapshot(
                        &self.owner,
                        self.generation,
                        list.as_ref(),
                        folder_data.as_ref(),
                        failed,
                        self.unread_first,
                    )
                })
                .ok()?;
            drop(services);
            if reader.previous.as_ref() != Some(&snapshot) {
                reader.previous = Some(snapshot.clone());
                return Some(snapshot);
            }
            let CatalogReader {
                lists,
                folder_changes,
                ..
            } = &mut *reader;
            tokio::select! {
                biased;
                _ = closed.changed() => return None,
                session = sessions.next() => { session?; }
                changed = lists.changed() => { changed.ok()?; }
                changed = folder_changes.changed() => { changed.ok()?; }
            }
        }
        None
    }

    /// Отзывает подписку при уходе с экрана или переключении организации.
    pub fn stop(&self) {
        self.closed.send_replace(true);
    }
}

/// Переносит только актуальное поколение, сохраняя известные строки при повторе.
fn snapshot(
    owner: &CoreOwner,
    generation: SessionGeneration,
    list: Option<&ChatList>,
    folders: Option<&FolderSnapshot>,
    folder_refresh_failed: bool,
    unread_first: Option<bool>,
) -> ChatCatalogSnapshot {
    let list = list.filter(|list| list.generation == generation);
    let status = match list.map(|list| list.status) {
        Some(ChatListStatus::Ready) => ChatCatalogStatus::Ready,
        Some(ChatListStatus::Failed) => ChatCatalogStatus::Failed,
        Some(ChatListStatus::Loading) | None => ChatCatalogStatus::Loading,
    };
    let chats = list.and_then(|list| list.chats.as_deref());
    let folders = folders.and_then(|snapshot| {
        let chats = chats.unwrap_or(&snapshot.chats);
        Some(
            snapshot
                .folders
                .as_ref()?
                .iter()
                .map(|folder| ChatFolderEntry {
                    id: folder.id.to_string(),
                    title: folder.title.clone(),
                    unread_count: snapshot.unread_count(folder.id),
                    stream_ids: match unread_first {
                        Some(unread_first) => {
                            snapshot.ordered_rows_for_catalog(folder.id, chats, unread_first)
                        }
                        None => snapshot.rows_for_catalog(folder.id, chats),
                    }
                    .into_iter()
                    .flatten()
                    .map(|row| row.chat.id.to_string())
                    .collect(),
                })
                .collect(),
        )
    });
    ChatCatalogSnapshot {
        owner: owner.clone().into(),
        generation: generation.0,
        status,
        rows: chats.map(|chats| {
            let chats = match unread_first {
                Some(unread_first) => FolderSnapshot::ordered_catalog(chats, unread_first),
                None => chats.iter().collect(),
            };
            chats
                .into_iter()
                .map(|chat| chat_row(chat, &owner.user_id, unread_first.unwrap_or(false)))
                .collect()
        }),
        folders,
        folder_refresh_failed,
    }
}

impl From<FolderError> for SectionReadError {
    /// Передаёт потерю сессии, прав и остальные ошибки сверки папок.
    fn from(error: FolderError) -> Self {
        match error {
            FolderError::Auth(error) => error.into(),
            FolderError::ReadOnly
            | FolderError::Source(SourceError::Unauthorized | SourceError::Forbidden) => {
                Self::Denied
            }
            FolderError::Unavailable => Self::NotFound,
            _ => Self::Unavailable,
        }
    }
}

/// Преобразует названия, UUID и счётчики, которые уже вернул Core.
fn chat_row(chat: &Chat, owner_id: &str, unread_first: bool) -> ChatCatalogEntry {
    ChatCatalogEntry {
        id: chat.id.to_string(),
        title: chat.name.clone(),
        direct: chat.direct,
        forward_target_available: chat.can_offer_forward_target(),
        encrypted: chat.metadata.encrypted == Some(true),
        unread_count: chat.metadata.unread_count,
        color: chat.metadata.color.filter(|color| *color <= 0xFF_FF_FF),
        notification_mode: chat
            .metadata
            .notification_mode
            .as_deref()
            .filter(|mode| matches!(*mode, "all_messages" | "mentions_only" | "muted"))
            .map(str::to_owned),
        avatar_revision: chat.metadata.avatar_file_id.map(|file| file.to_string()),
        topics: chat
            .topics_in_sidebar_order(unread_first)
            .into_iter()
            .map(|topic| topic_row(topic, owner_id))
            .collect(),
    }
}

/// Выбирает только превью сообщения, которое Core подтвердил последним для данной темы.
fn topic_row(topic: &Topic, owner_id: &str) -> ChatTopicEntry {
    let meta = &topic.metadata;
    let preview = topic.confirmed_preview();
    let author_id = preview
        .filter(|preview| !preview.author_id.is_nil())
        .map(|preview| preview.author_id.to_string());
    let author_is_own = author_id
        .as_deref()
        .is_some_and(|id| id.eq_ignore_ascii_case(owner_id));
    ChatTopicEntry {
        id: topic.id.to_string(),
        title: topic.name.clone(),
        unread_count: meta.unread_count,
        active_unread_count: meta.active_unread_count,
        passive_unread_count: meta.passive_unread_count,
        is_done: meta.is_done,
        is_default: meta.is_default,
        color: meta.color.filter(|color| *color <= 0xFF_FF_FF),
        notification_mode: meta
            .notification_mode
            .as_deref()
            .filter(|mode| matches!(*mode, "default" | "mute" | "unmute" | "follow"))
            .map(str::to_owned),
        preview: preview.and_then(|preview| preview.visible_text()),
        preview_author: preview
            .filter(|preview| !preview.author_id.is_nil() && !author_is_own)
            .and_then(|preview| preview.author_name.clone()),
        preview_author_is_own: author_is_own,
        preview_author_id: author_id,
        last_message_at: preview.map(|preview| preview.created_at.as_str().to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;
    use workspace_core::{
        messenger::catalog::{
            SidebarKeyServiceKind, SidebarPreview, SidebarPreviewBody, TopicMetadata,
        },
        storage::HistoryTime,
    };

    use super::*;

    /// Использует серверные поля темы и исключает превью другой строки или темы.
    #[test]
    fn topic_projection_keeps_confirmed_preview_and_rejects_stale_pairs() {
        let topic = Uuid::from_u128(1);
        let message = Uuid::from_u128(2);
        let author = Uuid::from_u128(3);
        let mut topic = Topic {
            id: topic,
            name: "Разработка".into(),
            metadata: TopicMetadata {
                is_done: true,
                is_default: true,
                color: Some(0x12_34_56),
                unread_count: Some(12),
                active_unread_count: Some(7),
                passive_unread_count: Some(5),
                notification_mode: Some("follow".into()),
                last_message_id: Some(message),
                updated_at: None,
                preview: Some(SidebarPreview {
                    message_id: message,
                    topic_id: topic,
                    author_id: author,
                    author_name: Some("Алиса".into()),
                    created_at: HistoryTime::parse("2026-10-14T12:00:00Z").unwrap(),
                    text: "Текст https://workspace.example/path".into(),
                }),
            },
        };
        let owner = author.to_string();
        let row = topic_row(&topic, &Uuid::from_u128(4).to_string());
        assert_eq!(row.title, "Разработка");
        assert_eq!(row.preview.as_deref(), Some("Текст"));
        assert_eq!(row.preview_author.as_deref(), Some("Алиса"));
        assert_eq!(row.preview_author_id.as_deref(), Some(owner.as_str()));
        assert!(!row.preview_author_is_own);
        let own_row = topic_row(&topic, &owner);
        assert!(own_row.preview_author_is_own && own_row.preview_author.is_none());
        assert!(row.is_done && row.is_default);
        assert_eq!(row.color, Some(0x12_34_56));
        assert_eq!(row.notification_mode.as_deref(), Some("follow"));
        assert_eq!(
            (
                row.unread_count,
                row.active_unread_count,
                row.passive_unread_count
            ),
            (Some(12), Some(7), Some(5))
        );
        assert!(row.last_message_at.is_some());

        topic.metadata.preview.as_mut().unwrap().topic_id = Uuid::from_u128(5);
        let wrong_topic = topic_row(&topic, &owner);
        assert!(
            wrong_topic.preview.is_none()
                && wrong_topic.preview_author.is_none()
                && wrong_topic.last_message_at.is_none()
        );
        topic.metadata.preview.as_mut().unwrap().topic_id = topic.id;
        topic.metadata.last_message_id = Some(Uuid::from_u128(6));
        assert!(topic_row(&topic, &owner).preview.is_none());

        topic.metadata.last_message_id = Some(message);
        let preview = topic.metadata.preview.as_mut().unwrap();
        preview.text = SidebarPreviewBody::KeyService(SidebarKeyServiceKind::Requested);
        preview.author_id = Uuid::nil();
        topic.metadata.notification_mode = Some("new_server_mode".into());
        topic.metadata.color = Some(0x01_00_00_00);
        let row = topic_row(&topic, &owner);
        assert!(
            row.preview.is_none()
                && row.preview_author_id.is_none()
                && row.preview_author.is_none()
        );
        assert!(row.color.is_none() && row.notification_mode.is_none());
    }
}
