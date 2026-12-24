//! Передаёт Kotlin общий каталог чатов, привязанный к подтверждённому входу.

use std::sync::Arc;

use futures::StreamExt;
use tokio::sync::{Mutex, watch};
use workspace_core::{
    bootstrap::{ChatList, ChatListStatus, ChatLists},
    context::{OwnerContext as CoreOwner, SessionGeneration},
    messenger::{FolderSnapshot, catalog::Chat, folders::FolderError},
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
    pub id: String,                // UUID темы.
    pub title: String,             // Название темы в каталоге.
    pub unread_count: Option<u64>, // Серверное число непрочитанных, если опубликовано.
}

/// Личный чат или канал, доступный выбранному входу.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatCatalogEntry {
    pub id: String,                  // UUID разговора.
    pub title: String,               // Название из общего каталога.
    pub direct: bool,                // Признак личного разговора.
    pub unread_count: Option<u64>,   // Серверное число непрочитанных, если опубликовано.
    pub topics: Vec<ChatTopicEntry>, // Темы канала из того же снимка.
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
    reader: Mutex<CatalogReader>,              // Только один вызов читает снимок.
    closed: watch::Sender<bool>,               // Отзывает подписку и будит читателя.
}

#[uniffi::export]
impl WorkspaceProfile {
    /// Подписывается на Core каталог при подтверждённом поколении.
    pub fn subscribe_to_chat_catalog(
        &self,
        owner: OwnerContext,
        generation: u64,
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

#[uniffi::export(async_runtime = "tokio")]
impl ChatCatalogSubscription {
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
                    stream_ids: snapshot
                        .rows_for_catalog(folder.id, chats)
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
        rows: chats.map(|chats| chats.iter().map(chat_row).collect()),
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
fn chat_row(chat: &Chat) -> ChatCatalogEntry {
    ChatCatalogEntry {
        id: chat.id.to_string(),
        title: chat.name.clone(),
        direct: chat.direct,
        unread_count: chat.metadata.unread_count,
        topics: chat
            .topics
            .iter()
            .map(|topic| ChatTopicEntry {
                id: topic.id.to_string(),
                title: topic.name.clone(),
                unread_count: topic.metadata.unread_count,
            })
            .collect(),
    }
}
