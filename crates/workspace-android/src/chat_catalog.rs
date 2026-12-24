//! Передаёт Kotlin общий каталог чатов, привязанный к подтверждённому входу.

use std::sync::Arc;

use futures::StreamExt;
use tokio::sync::{Mutex, watch};
use workspace_core::{
    bootstrap::{ChatList, ChatListStatus, ChatLists},
    context::{OwnerContext as CoreOwner, SessionGeneration},
    messenger::catalog::Chat,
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
}

/// Хранит читателя каталога и последний переданный снимок.
struct CatalogReader {
    lists: watch::Receiver<ChatLists>, // Списки, опубликованные Bootstrap.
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
}

#[uniffi::export]
impl ChatCatalogSubscription {
    /// Ждёт новый снимок или возвращает None при отзыве исходного входа.
    pub async fn next(&self) -> Option<ChatCatalogSnapshot> {
        let mut closed = self.closed.subscribe();
        let mut reader = self.reader.lock().await;
        let mut sessions = Box::pin(self.profile.upgrade()?.auth.subscribe());
        while !*closed.borrow() {
            let snapshot = self
                .profile
                .upgrade()?
                .auth
                .with_confirmed_generation(&self.owner, self.generation, || {
                    let lists = reader.lists.borrow_and_update();
                    snapshot(&self.owner, self.generation, lists.get(&self.owner))
                })
                .ok()?;
            if reader.previous.as_ref() != Some(&snapshot) {
                reader.previous = Some(snapshot.clone());
                return Some(snapshot);
            }
            tokio::select! {
                biased;
                _ = closed.changed() => return None,
                session = sessions.next() => { session?; }
                changed = reader.lists.changed() => { changed.ok()?; }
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
) -> ChatCatalogSnapshot {
    let list = list.filter(|list| list.generation == generation);
    let status = match list.map(|list| list.status) {
        Some(ChatListStatus::Ready) => ChatCatalogStatus::Ready,
        Some(ChatListStatus::Failed) => ChatCatalogStatus::Failed,
        Some(ChatListStatus::Loading) | None => ChatCatalogStatus::Loading,
    };
    ChatCatalogSnapshot {
        owner: owner.clone().into(),
        generation: generation.0,
        status,
        rows: list
            .and_then(|list| list.chats.as_ref())
            .map(|chats| chats.iter().map(chat_row).collect()),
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
