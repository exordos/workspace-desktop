//! Передаёт мобильной оболочке подписку на папки и доступные строки общего каталога.
//! Здесь описаны снимки, чтение, команды изменения, повтор сверки и проверка адреса темы.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use futures::{StreamExt, lock::Mutex as AsyncMutex};
use tokio::sync::watch;
use uuid::Uuid;
use workspace_core::{
    auth::Auth,
    bootstrap::{ChatCatalog, ChatLists},
    context::{OwnerContext as CoreOwnerContext, SessionGeneration},
    messenger::{
        FolderRow, FolderSnapshot,
        catalog::{Chat, SidebarPreview},
        folders::{ALL_CHATS_ID, Folder, FolderChanges, FolderError, FolderKind, Folders},
    },
    storage::HistoryScope,
};

use crate::{
    MobileAuth,
    catalog::preview_text,
    login::OwnerContext,
    mobile_auth::on_worker,
    session::{SessionError, SessionStream},
};

/// Состояние полного списка папок.
#[derive(uniffi::Enum, Debug, Clone, Copy, Eq, PartialEq)]
pub enum MobileFolderStatus {
    Pending,       // Полного списка ещё нет.
    Ready,         // Полный список сохранён, отложенной сверки нет.
    NeedsRefresh,  // Полный список сохранён, ожидается сверка.
    RefreshFailed, // Сверка списка завершилась ошибкой; сохранённое остаётся доступным.
}

/// Маршрут, доступный при выборе строки.
#[derive(uniffi::Enum, Debug, Clone, Copy, Eq, PartialEq)]
pub enum MobileFolderRowKind {
    Direct,  // Открывает историю личного чата.
    Channel, // Раскрывает доступные темы разговора.
}

/// Подтверждённая личная настройка уведомлений темы.
#[derive(uniffi::Enum, Debug, Clone, Copy, Eq, PartialEq)]
pub enum MobileTopicNotificationMode {
    Default, // Наследует настройку канала.
    Mute,    // Отключает уведомления темы.
    Unmute,  // Включает уведомления темы.
    Follow,  // Включает слежение за темой.
}

impl MobileTopicNotificationMode {
    /// Преобразует серверное значение без подстановки неизвестного режима.
    fn parse(value: &str) -> Option<Self> {
        match value {
            "default" => Some(Self::Default),
            "mute" => Some(Self::Mute),
            "unmute" => Some(Self::Unmute),
            "follow" => Some(Self::Follow),
            _ => None,
        }
    }
    /// Возвращает общую настройку Core.
    fn core(self) -> workspace_core::messenger::details::TopicNotificationMode {
        use workspace_core::messenger::details::TopicNotificationMode as Mode;
        match self {
            Self::Default => Mode::Default,
            Self::Mute => Mode::Mute,
            Self::Unmute => Mode::Unmute,
            Self::Follow => Mode::Follow,
        }
    }
    /// Возвращает мобильное представление общей настройки Core.
    fn from_core(mode: workspace_core::messenger::details::TopicNotificationMode) -> Self {
        use workspace_core::messenger::details::TopicNotificationMode as Mode;
        match mode {
            Mode::Default => Self::Default,
            Mode::Mute => Self::Mute,
            Mode::Unmute => Self::Unmute,
            Mode::Follow => Self::Follow,
        }
    }
}

/// Автор подтверждённого превью: свой текст локализует оболочка.
#[derive(uniffi::Enum, Debug, Clone, Eq, PartialEq)]
pub enum MobilePreviewAuthor {
    Own,                    // Сообщение текущего пользователя.
    Named { name: String }, // Известное имя другого автора.
}

/// Строка доступной темы.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileFolderTopic {
    pub id: String,                          // UUID темы внутри разговора.
    pub title: String,                       // Название темы из каталога.
    pub preview: Option<String>, // Видимый текст последнего сообщения, если он доступен.
    pub author: Option<MobilePreviewAuthor>, // Автор подтверждённого превью, если известен.
    pub color: Option<u32>,      // Корректный RGB доступной темы, если задан.
    pub last_message_at: Option<String>, // Известная дата последнего сообщения в UTC.
    pub unread: Option<u64>,     // Известный серверный счётчик темы.
    pub notification_mode: Option<MobileTopicNotificationMode>, // Подтверждённая настройка темы.
    pub notification_choices: Vec<MobileTopicNotificationMode>, // Разрешённые Core варианты при известных настройках.
}

/// Строка доступного разговора в конкретной папке.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileFolderRow {
    pub id: String,                          // UUID стрима разговора.
    pub title: String,                       // Имя разговора из каталога.
    pub kind: MobileFolderRowKind,           // Маршрут личного чата или раскрытие тем.
    pub peer_id: Option<String>,             // UUID собеседника личного чата для фото.
    pub default_topic_id: Option<String>,    // Подтверждённая тема личного чата, если известна.
    pub peer_username: Option<String>,       // Имя собеседника для поиска личного чата.
    pub peer_email: Option<String>,          // Адрес собеседника для поиска личного чата.
    pub preview: Option<String>, // Видимый текст последнего сообщения, если он доступен.
    pub author: Option<MobilePreviewAuthor>, // Автор подтверждённого превью канала, если известен.
    pub last_message_at: Option<String>, // Известная дата последнего сообщения в UTC.
    pub item_id: Option<String>, // UUID связи в этой папке, None у строки из дополнения каталога.
    pub pinned: bool,            // Закрепление именно в этой папке.
    pub unread: Option<u64>,     // Известное число непрочитанных.
    pub topics: Vec<MobileFolderTopic>, // Доступные темы, пусто у личного чата.
}

/// Команда изменения папки в одном подтверждённом входе.
#[derive(uniffi::Enum)]
pub enum MobileFolderCommand {
    Create {
        id: String,    // UUID новой папки, сохраняется между попытками.
        title: String, // Название для проверки и нормализации в Core.
    },
    Rename {
        id: String,    // UUID пользовательской папки.
        title: String, // Новое название.
    },
    Delete {
        id: String, // UUID папки из подтверждения удаления.
    },
    AddChat {
        folder_id: String, // UUID пользовательской папки.
        stream_id: String, // UUID разговора из разрешённого каталога.
    },
    RemoveChat {
        folder_id: String, // UUID пользовательской папки.
        item_id: String,   // UUID связи разговора именно с этой папкой.
    },
    SetPinned {
        folder_id: String, // UUID папки, где закрепляется разговор.
        item_id: String,   // UUID связи разговора именно с этой папкой.
        pinned: bool,      // Желаемое состояние закрепления.
    },
}

/// Причина сбоя изменения папки, доступная оболочке.
#[derive(uniffi::Error, Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobileFolderCommandError {
    StaleSession, // Вход завершился, его экран больше не может менять папки.
    InvalidTitle, // Название не прошло проверку Core.
    Unavailable,  // Папка исчезла, недоступна или её тип не допускает действие.
    Failed,       // Команда не была подтверждена и её можно повторить.
    NeedsRefresh, // Сервер мог принять команду, сначала нужна сверка.
}

impl std::fmt::Display for MobileFolderCommandError {
    /// Возвращает название причины без данных запроса.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for MobileFolderCommandError {}

impl From<FolderError> for MobileFolderCommandError {
    /// Различает отмену контекста, исправление ввода и неоднозначный результат.
    fn from(error: FolderError) -> Self {
        match error {
            FolderError::Auth(error) => match SessionError::from(error) {
                SessionError::Storage | SessionError::WorkerUnavailable => Self::Failed,
                _ => Self::StaleSession,
            },
            FolderError::InvalidChanges => Self::InvalidTitle,
            FolderError::InvalidFolderId
            | FolderError::Unavailable
            | FolderError::ReadOnly
            | FolderError::Rejected(401 | 403 | 404) => Self::Unavailable,
            FolderError::Unknown | FolderError::Refresh(_) => Self::NeedsRefresh,
            FolderError::Source(workspace_core::runtime::SourceError::Forbidden) => {
                Self::Unavailable
            }
            FolderError::Source(_) | FolderError::Storage(_) | FolderError::Rejected(_) => {
                Self::Failed
            }
        }
    }
}

/// Папка и её доступные строки в порядке Core.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileFolder {
    pub id: String,                 // UUID папки, нулевой UUID обозначает «Все чаты».
    pub title: String, // Название сервера. Для «Все чаты» может быть пустым до загрузки.
    pub unread: Option<u64>, // Подтверждённое число непрочитанных.
    pub allows_pin: bool, // Core разрешает закреплять связи папки известного типа.
    pub is_custom: bool, // Core допускает изменение названия и состава.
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
        let mut snapshot = project(&snapshot, previews.as_deref().unwrap_or_default());
        if snapshot.status != MobileFolderStatus::Ready
            && folders.refresh_failed(&self.owner, self.generation)
        {
            snapshot.status = MobileFolderStatus::RefreshFailed;
        }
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

    /// Выполняет команду через Core; результат каталога поступает через next.
    pub async fn execute(
        &self,
        command: MobileFolderCommand,
    ) -> Result<(), MobileFolderCommandError> {
        let (auth, folders) = self
            .source
            .lock()
            .unwrap()
            .clone()
            .ok_or(MobileFolderCommandError::StaleSession)?;
        let owner = self.owner.clone();
        let generation = self.generation;
        let result = on_worker(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| MobileFolderCommandError::Failed)?;
            runtime.block_on(execute_folder_command(
                &auth, &folders, &owner, generation, command,
            ))
        })
        .await
        .unwrap_or(Err(MobileFolderCommandError::NeedsRefresh));

        let source = self.source.lock().unwrap();
        let (auth, _) = source
            .as_ref()
            .ok_or(MobileFolderCommandError::StaleSession)?;
        auth.with_confirmed_generation(&self.owner, generation, || result)
            .map_err(|_| MobileFolderCommandError::StaleSession)?
    }

    /// Освобождает службы подписки и прерывает ожидающее чтение.
    pub fn close(&self) {
        self.source.lock().unwrap().take();
        self.closed.send_replace(true);
    }
}

/// Передаёт действие в существующие операции Core и запускает сверку при сомнительном результате.
async fn execute_folder_command(
    auth: &Auth,
    folders: &Folders,
    owner: &CoreOwnerContext,
    generation: SessionGeneration,
    command: MobileFolderCommand,
) -> Result<(), MobileFolderCommandError> {
    let parse_id =
        |id: &str| Uuid::parse_str(id).map_err(|_| MobileFolderCommandError::Unavailable);
    auth.with_confirmed_generation(owner, generation, || ())
        .map_err(|_| MobileFolderCommandError::StaleSession)?;
    let result = match command {
        MobileFolderCommand::Create { id, title } => folders
            .create_folder(auth, owner, generation, parse_id(&id)?, &title, None)
            .await
            .map(|_| ()),
        MobileFolderCommand::Rename { id, title } => {
            folders
                .update_folder(
                    auth,
                    owner,
                    generation,
                    parse_id(&id)?,
                    FolderChanges {
                        title: Some(title),
                        ..FolderChanges::default()
                    },
                )
                .await
        }
        MobileFolderCommand::Delete { id } => {
            folders
                .delete_folder(auth, owner, generation, parse_id(&id)?)
                .await
        }
        MobileFolderCommand::AddChat {
            folder_id,
            stream_id,
        } => folders
            .add_chat(
                auth,
                owner,
                generation,
                parse_id(&folder_id)?,
                parse_id(&stream_id)?,
            )
            .await
            .map(|_| ()),
        MobileFolderCommand::RemoveChat { folder_id, item_id } => {
            folders
                .remove_chat(
                    auth,
                    owner,
                    generation,
                    parse_id(&folder_id)?,
                    parse_id(&item_id)?,
                )
                .await
        }
        MobileFolderCommand::SetPinned {
            folder_id,
            item_id,
            pinned,
        } => {
            folders
                .set_pinned(
                    auth,
                    owner,
                    generation,
                    parse_id(&folder_id)?,
                    parse_id(&item_id)?,
                    pinned,
                )
                .await
        }
    };
    if let Err(error) = &result {
        log::debug!(
            "Core вернул ошибку команды папки: {:?}",
            std::mem::discriminant(error)
        );
        if matches!(error, FolderError::Unknown | FolderError::Refresh(_)) {
            // Core мог сохранить точечную сверку. Полная нужна, если эта запись не удалась.
            if let Err(error) = folders.retry(auth, owner, generation) {
                log::warn!("Не удалось поставить сверку папок после команды: {error}");
            }
        }
    }
    result.map_err(Into::into)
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
            allows_pin: folder.is_some_and(|folder| folder.kind != FolderKind::Unknown),
            is_custom: folder.is_some_and(|folder| folder.kind == FolderKind::Custom),
            rows: snapshot
                .rows(id)
                .unwrap_or_default()
                .into_iter()
                .map(|row| {
                    project_row(
                        &row,
                        previews.get(&row.chat.id).copied(),
                        &snapshot.owner.user_id,
                    )
                })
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
fn project_row(row: &FolderRow<'_>, previews: Option<&Chat>, owner_id: &str) -> MobileFolderRow {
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
                    author: preview.and_then(|preview| preview_author(preview, owner_id)),
                    color: topic.metadata.color.filter(|color| *color <= 0xFF_FF_FF),
                    last_message_at: preview.map(preview_date),
                    unread: topic.metadata.unread_count,
                    notification_mode: topic
                        .metadata
                        .notification_mode
                        .as_deref()
                        .and_then(MobileTopicNotificationMode::parse),
                    notification_choices: topic
                        .metadata
                        .notification_mode
                        .as_deref()
                        .and_then(MobileTopicNotificationMode::parse)
                        .zip(chat.metadata.notification_mode.as_deref().filter(|mode| {
                            matches!(*mode, "muted" | "all_messages" | "mentions_only")
                        }))
                        .map(|(mode, stream)| {
                            workspace_core::messenger::details::TopicNotificationMode::choices(
                                false,
                                stream == "muted",
                                mode.core(),
                            )
                            .iter()
                            .copied()
                            .map(MobileTopicNotificationMode::from_core)
                            .collect()
                        })
                        .unwrap_or_default(),
                }
            })
            .collect()
    };
    MobileFolderRow {
        peer_id: chat
            .direct
            .then_some(chat.metadata.direct_peer_id)
            .flatten()
            .filter(|id| !id.is_nil())
            .map(|id| id.to_string()),
        id: chat.id.to_string(),
        title: chat.name.clone(),
        kind: if chat.direct {
            MobileFolderRowKind::Direct
        } else {
            MobileFolderRowKind::Channel
        },
        default_topic_id: chat
            .direct
            .then_some(chat.metadata.default_topic_id)
            .flatten()
            .map(|id| id.to_string()),
        peer_username: chat.metadata.direct_peer_username.clone(),
        peer_email: chat.metadata.direct_peer_email.clone(),
        item_id: row.item.map(|item| item.id.to_string()),
        pinned: row.item.is_some_and(|item| item.pinned_at.is_some()),
        unread: row
            .item
            .map(|item| u64::from(item.unread_count))
            .or(chat.metadata.unread_count),
        preview: chat_preview.and_then(preview_text),
        author: (!chat.direct)
            .then(|| chat_preview.and_then(|preview| preview_author(preview, owner_id)))
            .flatten(),
        last_message_at: chat_preview.map(preview_date),
        topics,
    }
}

/// Возвращает автора только по известному идентификатору или имени.
fn preview_author(preview: &SidebarPreview, owner_id: &str) -> Option<MobilePreviewAuthor> {
    if !preview.author_id.is_nil() && Uuid::parse_str(owner_id).ok() == Some(preview.author_id) {
        Some(MobilePreviewAuthor::Own)
    } else {
        preview
            .author_name
            .as_ref()
            .filter(|name| !name.trim().is_empty())
            .map(|name| MobilePreviewAuthor::Named { name: name.clone() })
    }
}

/// Возвращает дату без сетевых идентификаторов и других полей сообщения.
fn preview_date(preview: &SidebarPreview) -> String {
    preview.created_at.as_str().to_owned()
}

#[cfg(test)]
mod tests;

/// Создаёт обычную тему только в канале актуального снимка текущего входа.
#[uniffi::export]
impl MobileAuth {
    /// Повтор принимает прежний UUID и передаёт проверку имени и прав в Core.
    pub async fn create_mobile_topic(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: String,
        topic_id: String,
        name: String,
    ) -> Result<(), crate::direct_chat::MobileDirectChatError> {
        use crate::direct_chat::MobileDirectChatError as Error;
        use workspace_core::messenger::sidebar_actions::SidebarStreamAction;
        let owner: CoreOwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let stream_id = Uuid::parse_str(&stream_id).map_err(|_| Error::Rejected)?;
        let topic_id = Uuid::parse_str(&topic_id).map_err(|_| Error::Rejected)?;
        let (auth, services) = self.direct_chat_services().ok_or(Error::StaleSession)?;
        let snapshot = services
            .folders
            .snapshot(&auth, &owner, generation)
            .map_err(|_| Error::StaleSession)?;
        if !snapshot
            .chats
            .iter()
            .any(|chat| chat.id == stream_id && !chat.direct)
        {
            return Err(Error::Rejected);
        }
        let request_owner = owner.clone();
        let result = on_worker(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Unavailable)?;
            runtime.block_on(async move {
                services
                    .source
                    .update_sidebar_stream(
                        &services.sync,
                        &request_owner,
                        generation,
                        stream_id,
                        SidebarStreamAction::CreateTopic { id: topic_id, name },
                    )
                    .await
                    .map(|_| ())
                    .map_err(Error::from)
            })
        })
        .await
        .unwrap_or(Err(Error::Unavailable));
        let (auth, _) = self.direct_chat_services().ok_or(Error::StaleSession)?;
        auth.with_confirmed_generation(&owner, generation, || result)
            .map_err(Error::from)?
    }
}

/// Переименовывает только тему, доступную в снимке текущего входа.
#[uniffi::export]
impl MobileAuth {
    /// Повтор того же названия безопасен после принятого сервером запроса.
    pub async fn rename_mobile_topic(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: String,
        topic_id: String,
        name: String,
    ) -> Result<(), crate::direct_chat::MobileDirectChatError> {
        use crate::direct_chat::MobileDirectChatError as Error;
        use workspace_core::messenger::details::SidebarTopicAction;
        let owner: CoreOwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let stream_id = Uuid::parse_str(&stream_id).map_err(|_| Error::Rejected)?;
        let topic_id = Uuid::parse_str(&topic_id).map_err(|_| Error::Rejected)?;
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(Error::Rejected);
        }
        let (auth, services) = self.direct_chat_services().ok_or(Error::StaleSession)?;
        let snapshot = services
            .folders
            .snapshot(&auth, &owner, generation)
            .map_err(|_| Error::StaleSession)?;
        let topic = snapshot
            .chats
            .iter()
            .find(|chat| chat.id == stream_id && !chat.direct)
            .and_then(|chat| chat.topics.iter().find(|topic| topic.id == topic_id))
            .ok_or(Error::Rejected)?;
        if topic.name == name {
            return Ok(());
        }
        let request_owner = owner.clone();
        let result = on_worker(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Unavailable)?;
            runtime.block_on(async move {
                services
                    .source
                    .update_sidebar_topic(
                        &services.sync,
                        &request_owner,
                        generation,
                        stream_id,
                        topic_id,
                        SidebarTopicAction::Rename(name),
                    )
                    .await
                    .map_err(Error::from)
            })
        })
        .await
        .unwrap_or(Err(Error::Unavailable));
        let (auth, _) = self.direct_chat_services().ok_or(Error::StaleSession)?;
        auth.with_confirmed_generation(&owner, generation, || result)
            .map_err(Error::from)?
    }
}

/// Удерживает запрет конкурирующих запросов до завершения фонового потока.
struct TopicNotificationGuard {
    locks: Arc<Mutex<HashSet<(CoreOwnerContext, Uuid, Uuid)>>>, // Общие незавершённые запросы профиля.
    key: (CoreOwnerContext, Uuid, Uuid),                        // Владелец и адрес темы запроса.
}

impl TopicNotificationGuard {
    /// Занимает тему на время фонового запроса или отклоняет параллельную команду.
    fn acquire(
        locks: Arc<Mutex<HashSet<(CoreOwnerContext, Uuid, Uuid)>>>,
        key: (CoreOwnerContext, Uuid, Uuid),
    ) -> Option<Self> {
        if !locks.lock().unwrap().insert(key.clone()) {
            return None;
        }
        Some(Self { locks, key })
    }
}

impl Drop for TopicNotificationGuard {
    /// Освобождает адрес только после завершения фоновой операции.
    fn drop(&mut self) {
        self.locks.lock().unwrap().remove(&self.key);
    }
}

/// Изменяет личную настройку только темы текущего подтверждённого канала.
#[uniffi::export]
impl MobileAuth {
    /// Повтор того же значения безопасен благодаря проверке Core на сервере.
    pub async fn set_mobile_topic_notifications(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: String,
        topic_id: String,
        mode: MobileTopicNotificationMode,
    ) -> Result<(), crate::direct_chat::MobileDirectChatError> {
        use crate::direct_chat::MobileDirectChatError as Error;
        use workspace_core::messenger::details::{SidebarTopicAction, TopicNotificationMode};
        let owner: CoreOwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let stream_id = Uuid::parse_str(&stream_id).map_err(|_| Error::Rejected)?;
        let topic_id = Uuid::parse_str(&topic_id).map_err(|_| Error::Rejected)?;
        let (auth, services) = self.direct_chat_services().ok_or(Error::StaleSession)?;
        let snapshot = services
            .folders
            .snapshot(&auth, &owner, generation)
            .map_err(|_| Error::StaleSession)?;
        let chat = snapshot
            .chats
            .iter()
            .find(|chat| chat.id == stream_id && !chat.direct)
            .ok_or(Error::Rejected)?;
        let topic = chat
            .topics
            .iter()
            .find(|topic| topic.id == topic_id)
            .ok_or(Error::Rejected)?;
        let current = topic
            .metadata
            .notification_mode
            .as_deref()
            .and_then(MobileTopicNotificationMode::parse)
            .ok_or(Error::Rejected)?;
        let stream = chat
            .metadata
            .notification_mode
            .as_deref()
            .filter(|value| matches!(*value, "muted" | "all_messages" | "mentions_only"))
            .ok_or(Error::Rejected)?;
        if !TopicNotificationMode::choices(false, stream == "muted", current.core())
            .contains(&mode.core())
        {
            return Err(Error::Rejected);
        }
        let key = (owner.clone(), stream_id, topic_id);
        let guard = TopicNotificationGuard::acquire(self.topic_notification_locks.clone(), key)
            .ok_or(Error::Unavailable)?;
        let request_owner = owner.clone();
        let result = on_worker(move || {
            let _guard = guard;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Error::Unavailable)?;
            runtime.block_on(async move {
                services
                    .source
                    .update_sidebar_topic(
                        &services.sync,
                        &request_owner,
                        generation,
                        stream_id,
                        topic_id,
                        SidebarTopicAction::SetNotifications(mode.core()),
                    )
                    .await
                    .map_err(Error::from)
            })
        })
        .await
        .unwrap_or(Err(Error::Unavailable));
        let (auth, _) = self.direct_chat_services().ok_or(Error::StaleSession)?;
        auth.with_confirmed_generation(&owner, generation, || result)
            .map_err(Error::from)?
    }
}
