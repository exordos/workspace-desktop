//! Передаёт мобильной оболочке подписку на папки и доступные строки общего каталога.
//! Здесь описаны снимки, их чтение, повтор сверки и проверка адреса темы.

use std::{collections::HashMap, sync::Mutex};

use futures::{StreamExt, lock::Mutex as AsyncMutex};
use tokio::sync::watch;
use workspace_core::{
    auth::Auth,
    bootstrap::{ChatCatalog, ChatLists},
    context::{OwnerContext as CoreOwnerContext, SessionGeneration},
    messenger::{
        FolderRow, FolderSnapshot,
        catalog::{Chat, SidebarPreview},
        folders::{ALL_CHATS_ID, Folder, FolderError, Folders},
    },
    storage::HistoryScope,
};

use crate::{
    catalog::preview_text,
    login::OwnerContext,
    session::{SessionError, SessionStream},
};

/// Состояние полного списка папок.
#[derive(uniffi::Enum, Debug, Clone, Copy, Eq, PartialEq)]
pub enum MobileFolderStatus {
    Pending,      // Полного списка ещё нет.
    Ready,        // Полный список сохранён, отложенной сверки нет.
    NeedsRefresh, // Полный список сохранён, ожидается сверка.
}

/// Маршрут, доступный при выборе строки.
#[derive(uniffi::Enum, Debug, Clone, Copy, Eq, PartialEq)]
pub enum MobileFolderRowKind {
    Direct,  // Открывает историю личного чата.
    Channel, // Раскрывает доступные темы разговора.
}

/// Строка доступной темы.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileFolderTopic {
    pub id: String,                      // UUID темы внутри разговора.
    pub title: String,                   // Название темы из каталога.
    pub preview: Option<String>,         // Видимый текст последнего сообщения, если он доступен.
    pub last_message_at: Option<String>, // Известная дата последнего сообщения в UTC.
    pub unread: Option<u64>,             // Известный серверный счётчик темы.
}

/// Строка доступного разговора в конкретной папке.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileFolderRow {
    pub id: String,                      // UUID стрима разговора.
    pub title: String,                   // Имя разговора из каталога.
    pub kind: MobileFolderRowKind,       // Маршрут личного чата или раскрытие тем.
    pub preview: Option<String>,         // Видимый текст последнего сообщения, если он доступен.
    pub last_message_at: Option<String>, // Известная дата последнего сообщения в UTC.
    pub pinned: bool,                    // Закрепление именно в этой папке.
    pub unread: Option<u64>,             // Известное число непрочитанных.
    pub topics: Vec<MobileFolderTopic>,  // Доступные темы, пусто у личного чата.
}

/// Папка и её доступные строки в порядке Core.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileFolder {
    pub id: String,                 // UUID папки, нулевой UUID обозначает «Все чаты».
    pub title: String, // Название сервера. Для «Все чаты» может быть пустым до загрузки.
    pub unread: Option<u64>, // Подтверждённое число непрочитанных.
    pub rows: Vec<MobileFolderRow>, // Видимые разговоры в порядке этой папки.
}

/// Папки и строки текущего подтверждённого входа.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileFolderSnapshot {
    pub owner: OwnerContext,        // Аккаунт, организация и проект снимка.
    pub generation: u64,            // Поколение подтверждённого входа.
    pub status: MobileFolderStatus, // Наличие списка и ожидающей сверки.
    pub folders: Option<Vec<MobileFolder>>, // None до получения полного списка, пустой Vec когда других папок нет.
    pub all_chats: MobileFolder, // «Все чаты» из активного каталога, с дополнениями Core.
}

/// Источники обновлений и последний переданный снимок.
struct Reader {
    changes: watch::Receiver<u64>, // Изменения папок, каталога и счётчиков в SQLite.
    lists: watch::Receiver<ChatLists>, // Видимые превью от той же загрузки каталога.
    sessions: SessionStream,       // Будит читателя при отзыве входа.
    previous: Option<MobileFolderSnapshot>, // Повтор одинакового снимка не передаём.
}

/// Подписка на папки, привязанная к одному владельцу и поколению входа.
#[derive(uniffi::Object)]
pub struct MobileFolderSubscription {
    source: Mutex<Option<(Auth, Folders)>>, // Общие сервисы профиля до закрытия подписки.
    owner: CoreOwnerContext,                // Аккаунт, организация, проект и пользователь.
    generation: SessionGeneration,          // Поколение на момент открытия.
    reader: AsyncMutex<Reader>,             // Только один next читает обновления.
    closed: watch::Sender<bool>,            // Будит ожидающий next при закрытии.
}

impl MobileFolderSubscription {
    /// Подписывается на изменения подтверждённого входа и общего каталога.
    pub(crate) fn subscribe(
        auth: &Auth,
        folders: Folders,
        catalog: &ChatCatalog,
        owner: CoreOwnerContext,
        generation: SessionGeneration,
    ) -> Result<Self, SessionError> {
        auth.with_confirmed_generation(&owner, generation, || ())?;
        let changes = folders.subscribe();
        Ok(Self {
            source: Mutex::new(Some((auth.clone(), folders))),
            owner,
            generation,
            reader: AsyncMutex::new(Reader {
                changes,
                lists: catalog.subscribe(),
                sessions: Box::pin(auth.subscribe()),
                previous: None,
            }),
            closed: watch::channel(false).0,
        })
    }

    /// Читает разрешённый снимок и дополняет его совпадающими превью того же входа.
    fn read_snapshot(&self, reader: &mut Reader) -> Option<MobileFolderSnapshot> {
        reader.changes.borrow_and_update();
        let previews = reader
            .lists
            .borrow_and_update()
            .get(&self.owner)
            .filter(|list| list.generation == self.generation)
            .and_then(|list| list.chats.clone());
        let source = self.source.lock().unwrap();
        let (auth, folders) = source.as_ref()?;
        let snapshot = match folders.snapshot(auth, &self.owner, self.generation) {
            Ok(snapshot) => snapshot,
            Err(FolderError::Auth(_)) => return None,
            Err(error) => {
                log::warn!("Не удалось прочитать папки мобильного профиля: {error}");
                return None;
            }
        };
        let snapshot = project(&snapshot, previews.as_deref().unwrap_or_default());
        auth.with_confirmed_generation(&self.owner, self.generation, || snapshot)
            .ok()
    }
}

#[uniffi::export]
impl MobileFolderSubscription {
    /// Ждёт новый снимок текущего входа. Закрытие или отзыв входа завершает чтение.
    pub async fn next(&self) -> Option<MobileFolderSnapshot> {
        let mut closed = self.closed.subscribe();
        let mut reader = self.reader.lock().await;
        while !*closed.borrow() {
            let snapshot = self.read_snapshot(&mut reader)?;
            if reader.previous.as_ref() != Some(&snapshot) {
                reader.previous = Some(snapshot.clone());
                return Some(snapshot);
            }
            let Reader {
                changes,
                lists,
                sessions,
                ..
            } = &mut *reader;
            tokio::select! {
                biased;
                _ = closed.changed() => return None,
                session = sessions.next() => { session?; }
                changed = changes.changed() => { changed.ok()?; }
                changed = lists.changed() => { changed.ok()?; }
            }
        }
        None
    }

    /// Ставит сверку выбранного входа в очередь Core. Свежий снимок придёт отдельно.
    pub fn retry(&self) -> Result<(), SessionError> {
        let source = self.source.lock().unwrap();
        let (auth, folders) = source.as_ref().ok_or(SessionError::Closed)?;
        folders
            .retry(auth, &self.owner, self.generation)
            .map_err(|error| {
                match error {
                    FolderError::Auth(error) => error.into(),
                    // В этой операции Core может вернуть только ошибку входа или записи очереди.
                    _ => SessionError::Storage,
                }
            })
    }

    /// Освобождает службы подписки и прерывает ожидающее чтение.
    pub fn close(&self) {
        self.source.lock().unwrap().take();
        self.closed.send_replace(true);
    }
}

/// Проверяет, что точный адрес темы ещё есть в активном каталоге этого входа.
pub(crate) fn topic_visible(snapshot: &FolderSnapshot, scope: HistoryScope) -> bool {
    scope.topic_id.is_some_and(|topic_id| {
        snapshot.chats.iter().any(|chat| {
            chat.id == scope.stream_id
                && !chat.direct
                && chat.topics.iter().any(|topic| topic.id == topic_id)
        })
    })
}

/// Сохраняет состав, порядок и счётчики папок из согласованного снимка SQLite.
fn project(snapshot: &FolderSnapshot, previews: &[Chat]) -> MobileFolderSnapshot {
    let previews: HashMap<_, _> = previews.iter().map(|chat| (chat.id, chat)).collect();
    let folder = |folder: Option<&Folder>| {
        let id = folder.map_or(ALL_CHATS_ID, |folder| folder.id);
        MobileFolder {
            id: id.to_string(),
            title: folder.map_or_else(String::new, |folder| folder.title.clone()),
            unread: snapshot.unread_count(id).map(u64::from),
            rows: snapshot
                .rows(id)
                .unwrap_or_default()
                .into_iter()
                .map(|row| project_row(&row, previews.get(&row.chat.id).copied()))
                .collect(),
        }
    };
    let all = snapshot
        .folders
        .as_deref()
        .and_then(|folders| folders.iter().find(|folder| folder.id == ALL_CHATS_ID));
    let status = if snapshot.folders.is_none() {
        MobileFolderStatus::Pending
    } else if snapshot.needs_refresh {
        MobileFolderStatus::NeedsRefresh
    } else {
        MobileFolderStatus::Ready
    };
    MobileFolderSnapshot {
        owner: snapshot.owner.clone().into(),
        generation: snapshot.generation.0,
        status,
        all_chats: folder(all),
        folders: snapshot.folders.as_ref().map(|folders| {
            folders
                .iter()
                .filter(|item| item.id != ALL_CHATS_ID)
                .map(|item| folder(Some(item)))
                .collect()
        }),
    }
}

/// Берёт превью только для разрешённых разговора, темы и последнего сообщения.
fn project_row(row: &FolderRow<'_>, previews: Option<&Chat>) -> MobileFolderRow {
    let chat = row.chat;
    let previews = previews.filter(|view| view.direct == chat.direct);
    let chat_preview = previews
        .and_then(|view| view.metadata.preview.as_ref())
        .filter(|preview| {
            Some(preview.message_id) == chat.metadata.last_message_id
                && (chat.direct || chat.topics.iter().any(|topic| topic.id == preview.topic_id))
        });
    let topics = if chat.direct {
        Vec::new()
    } else {
        let topic_previews: HashMap<_, _> = previews
            .into_iter()
            .flat_map(|chat| &chat.topics)
            .filter_map(|topic| Some((topic.id, topic.metadata.preview.as_ref()?)))
            .collect();
        chat.topics
            .iter()
            .map(|topic| {
                let preview = topic_previews.get(&topic.id).copied().filter(|preview| {
                    preview.topic_id == topic.id
                        && Some(preview.message_id) == topic.metadata.last_message_id
                });
                MobileFolderTopic {
                    id: topic.id.to_string(),
                    title: topic.name.clone(),
                    preview: preview.and_then(preview_text),
                    last_message_at: preview.map(preview_date),
                    unread: topic.metadata.unread_count,
                }
            })
            .collect()
    };
    MobileFolderRow {
        id: chat.id.to_string(),
        title: chat.name.clone(),
        kind: if chat.direct {
            MobileFolderRowKind::Direct
        } else {
            MobileFolderRowKind::Channel
        },
        pinned: row.item.is_some_and(|item| item.pinned_at.is_some()),
        unread: row
            .item
            .map(|item| u64::from(item.unread_count))
            .or(chat.metadata.unread_count),
        preview: chat_preview.and_then(preview_text),
        last_message_at: chat_preview.map(preview_date),
        topics,
    }
}

/// Возвращает дату без сетевых идентификаторов и других полей сообщения.
fn preview_date(preview: &SidebarPreview) -> String {
    preview.created_at.as_str().to_owned()
}

#[cfg(test)]
mod tests;
