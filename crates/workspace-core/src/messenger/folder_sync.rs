//! Собирает представление папок из одного снимка SQLite.
//! После догонки журнала сверяет помеченные папки и каталог активного аккаунта.

use std::{
    cmp::Reverse,
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{sync::watch, time::sleep};
use uuid::Uuid;

use crate::{
    auth::{Auth, SessionSnapshot},
    context::{OwnerContext, SessionGeneration},
    storage::StorageError,
    sync::Sync,
};

use super::{
    MessengerSource,
    catalog::Chat,
    folders::{Folder, FolderError, FolderItem, Folders},
};

const BATCH_DELAY: Duration = Duration::from_millis(150);
const INITIAL_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(30);

/// Хранит сбой текущего входа и будит его сверку по ручному запросу.
#[derive(Default)]
pub(super) struct RefreshState {
    failed: Mutex<HashMap<OwnerContext, SessionGeneration>>, // Последний сбой сверки каждого профиля.
    retries: Mutex<HashMap<OwnerContext, watch::Sender<()>>>, // Ручные повторы активных профилей.
}

impl RefreshState {
    /// Возвращает канал ручного повтора исходного профиля.
    fn retry_signal(&self, owner: &OwnerContext) -> watch::Sender<()> {
        self.retries
            .lock()
            .unwrap()
            .entry(owner.clone())
            .or_default()
            .clone()
    }
}

/// Данные папок и доступных чатов одного входа, прочитанные вместе.
#[derive(Debug)]
pub struct FolderSnapshot {
    pub owner: OwnerContext, // Аккаунт и проект, которым принадлежат данные.
    pub generation: SessionGeneration, // Поколение входа, в котором снимок был прочитан.
    pub folders: Option<Vec<Folder>>, // Полный сохранённый список. None означает отсутствие снимка.
    pub chats: Vec<Chat>,    // Каталог доступных разговоров этого владельца.
    pub all_chats_unread: Option<u32>, // Общий счётчик, который использует Dock.
    pub needs_refresh: bool, // Есть папки, по которым ещё нужна сверка с сервером.
}

/// Строка разговора с настройками именно выбранной папки.
#[derive(Clone, Copy, Debug)]
pub struct FolderRow<'a> {
    pub chat: &'a Chat,               // Имя, UUID и доступные темы из общего каталога.
    pub item: Option<&'a FolderItem>, // Связь, счётчики и закрепление. None для дополнения «Все чаты».
}

impl FolderRow<'_> {
    /// Использует счётчик выбранной папки, а вне папки — активный счётчик каталога.
    fn has_active_unread(&self) -> bool {
        let metadata = &self.chat.metadata;
        if metadata.notification_mode.as_deref() == Some("muted")
            && !self.chat.topics.iter().any(|topic| {
                matches!(
                    topic.metadata.notification_mode.as_deref(),
                    Some("unmute" | "follow")
                )
            })
        {
            return false;
        }
        self.item
            .map(|item| u64::from(item.active_unread_count))
            .or(metadata.active_unread_count)
            .or(metadata.unread_count)
            .is_some_and(|count| count > 0)
    }
}

impl FolderSnapshot {
    /// Возвращает подтверждённое непрочитанное, используя для «Все чаты» счётчик Dock.
    pub fn unread_count(&self, folder_id: Uuid) -> Option<u32> {
        if folder_id.is_nil() {
            self.all_chats_unread
        } else {
            self.folder(folder_id).map(|folder| folder.unread_count)
        }
    }

    /// Возвращает строки доступной папки. «Все чаты» дополняет активным каталогом.
    pub fn rows(&self, folder_id: Uuid) -> Option<Vec<FolderRow<'_>>> {
        self.rows_for_catalog(folder_id, &self.chats)
    }

    /// Применяет состав, закрепление и порядок папки к актуальному каталогу того же входа.
    pub fn rows_for_catalog<'a>(
        &'a self,
        folder_id: Uuid,
        catalog: &'a [Chat],
    ) -> Option<Vec<FolderRow<'a>>> {
        let folder = self.folder(folder_id);
        if folder.is_none() && !folder_id.is_nil() {
            return None;
        }
        let mut chats: HashMap<_, _> = catalog.iter().map(|chat| (chat.id, chat)).collect();
        let mut rows: Vec<_> = folder
            .into_iter()
            .flat_map(|folder| &folder.items)
            .filter_map(|item| {
                chats.remove(&item.stream_id).map(|chat| FolderRow {
                    chat,
                    item: Some(item),
                })
            })
            .collect();
        // Внутри групп сохраняем порядок серверного снимка, а дополнение берём в порядке каталога.
        rows.sort_by_key(|row| row.item.is_none_or(|item| item.pinned_at.is_none()));
        if folder_id.is_nil() {
            rows.extend(
                catalog
                    .iter()
                    .filter(|chat| chats.contains_key(&chat.id))
                    .map(|chat| FolderRow { chat, item: None }),
            );
        }
        Some(rows)
    }

    /// Применяет выбранный порядок каналов внутри уже собранного состава папки.
    pub fn ordered_rows_for_catalog<'a>(
        &'a self,
        folder_id: Uuid,
        catalog: &'a [Chat],
        unread_first: bool,
    ) -> Option<Vec<FolderRow<'a>>> {
        let rows = self.rows_for_catalog(folder_id, catalog)?;
        Some(order_sidebar_channels(rows, unread_first))
    }

    /// Упорядочивает исходный каталог, когда снимок папок ещё не получен.
    pub fn ordered_catalog(catalog: &[Chat], unread_first: bool) -> Vec<&Chat> {
        let rows = catalog
            .iter()
            .map(|chat| FolderRow { chat, item: None })
            .collect();
        order_sidebar_channels(rows, unread_first)
            .into_iter()
            .map(|row| row.chat)
            .collect()
    }

    /// Находит папку в сохранённом полном снимке.
    fn folder(&self, folder_id: Uuid) -> Option<&Folder> {
        self.folders
            .as_ref()?
            .iter()
            .find(|folder| folder.id == folder_id)
    }
}

/// Сортирует каналы внутри групп закрепления и оставляет личные чаты на исходных местах.
fn order_sidebar_channels(mut rows: Vec<FolderRow<'_>>, unread_first: bool) -> Vec<FolderRow<'_>> {
    for pinned in [true, false] {
        let belongs = |row: &FolderRow<'_>| {
            !row.chat.direct && row.item.is_some_and(|item| item.pinned_at.is_some()) == pinned
        };
        let mut channels: Vec<_> = rows.iter().filter(|row| belongs(row)).copied().collect();
        channels.sort_by_key(|row| {
            let metadata = &row.chat.metadata;
            let unread = unread_first && row.has_active_unread();
            // Если Core ещё не подтвердил последнее сообщение, оставляем исходный порядок среди таких строк.
            let activity = metadata
                .preview
                .as_ref()
                .filter(|preview| Some(preview.message_id) == metadata.last_message_id)
                .map(|preview| preview.created_at.as_str());
            (Reverse(unread), Reverse(activity))
        });
        for (slot, channel) in rows.iter_mut().filter(|row| belongs(row)).zip(channels) {
            *slot = channel;
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        messenger::{
            catalog::{ChatMetadata, MessagePreview, SidebarPreview, SidebarPreviewBody},
            folders::ChatType,
        },
        storage::HistoryTime,
    };

    /// Проверяет дату, приоритет непрочитанного, закрепление и места личных чатов.
    #[test]
    fn sidebar_channels_use_confirmed_activity_without_moving_direct_slots() {
        let catalog: Vec<_> = (1..=7)
            .map(|index| Chat {
                id: Uuid::from_u128(index),
                name: index.to_string(),
                direct: index == 2,
                topics: Vec::new(),
                metadata: ChatMetadata {
                    unread_count: (index != 4).then_some(u64::from([3, 5, 6, 7].contains(&index))),
                    active_unread_count: match index {
                        5 => Some(1),
                        6 => Some(0), // Есть только пассивное непрочитанное в каталоге.
                        _ => None,
                    },
                    notification_mode: (index == 7).then(|| "muted".to_owned()),
                    last_message_id: Some(Uuid::from_u128(index + 20)),
                    preview: match index {
                        1 => Some((12, 21)),
                        3 => Some((1, 23)),
                        5 => Some((11, 25)),
                        6 => Some((26, 26)),
                        7 => Some((28, 99)), // Превью другой редакции не участвует в сортировке.
                        _ => None,
                    }
                    .map(|(day, message_id)| SidebarPreview {
                        message_id: Uuid::from_u128(message_id),
                        topic_id: Uuid::nil(),
                        author_id: Uuid::nil(),
                        author_name: None,
                        created_at: HistoryTime::parse(&format!("2026-10-{day:02}T12:00:00Z"))
                            .unwrap(),
                        text: SidebarPreviewBody::Summary(MessagePreview::default()),
                    }),
                    ..Default::default()
                },
            })
            .collect();
        let pinned = |index: usize| index < 3;
        let items: Vec<_> = catalog
            .iter()
            .enumerate()
            .map(|(index, chat)| FolderItem {
                id: chat.id,
                stream_id: chat.id,
                chat_type: if chat.direct {
                    ChatType::Private
                } else {
                    ChatType::Stream
                },
                pinned_at: pinned(index).then(String::new),
                order_index: None,
                unread_count: u32::from([3, 4, 5, 6].contains(&chat.id.as_u128())),
                active_unread_count: u32::from([3, 4, 6].contains(&chat.id.as_u128())),
                passive_unread_count: u32::from(chat.id.as_u128() == 5),
                created_at: String::new(),
                updated_at: String::new(),
            })
            .collect();
        let rows: Vec<_> = catalog
            .iter()
            .zip(&items)
            .map(|(chat, item)| FolderRow {
                chat,
                item: Some(item),
            })
            .collect();
        let order = |unread| {
            order_sidebar_channels(rows.clone(), unread)
                .iter()
                .map(|row| row.chat.id.as_u128())
                .collect::<Vec<_>>()
        };
        assert_eq!(order(false), [1, 2, 3, 6, 5, 4, 7]);
        assert_eq!(order(true), [3, 2, 1, 6, 4, 5, 7]);
        let ids = |unread| {
            FolderSnapshot::ordered_catalog(&catalog, unread)
                .into_iter()
                .map(|chat| chat.id.as_u128())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(false), [6, 2, 1, 5, 3, 4, 7]);
        assert_eq!(ids(true), [5, 2, 3, 6, 1, 4, 7]);
    }
}

impl Folders {
    /// Читает папки, доступные разговоры и счётчик под защитой текущего поколения сессии.
    pub fn snapshot(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<FolderSnapshot, FolderError> {
        auth.with_confirmed_generation(owner, generation, || {
            let view = self.storage.folder_view(owner)?;
            let chats = view
                .catalog
                .map(|json| serde_json::from_str(&json))
                .transpose()
                .map_err(StorageError::from)?
                .unwrap_or_default();
            Ok(FolderSnapshot {
                owner: owner.clone(),
                generation,
                folders: view.folders,
                chats,
                all_chats_unread: view.unread,
                needs_refresh: view.needs_refresh,
            })
        })?
    }

    /// Сообщает о фиксации данных. Подписчик перечитывает снимок для своего активного входа.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.storage.folder_changes()
    }

    /// Проверяет, завершился ли последний запрос сверки ошибкой в этом входе.
    pub fn refresh_failed(&self, owner: &OwnerContext, generation: SessionGeneration) -> bool {
        self.refresh.failed.lock().unwrap().get(owner) == Some(&generation)
    }

    /// Обновляет ошибку в том же входе и уведомляет читателей сохранённого снимка.
    fn update_refresh_failure(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        failed: bool,
    ) {
        let changed = {
            let mut failures = self.refresh.failed.lock().unwrap();
            if failed {
                failures.insert(owner.clone(), generation) != Some(generation)
            } else {
                failures.remove(owner).is_some()
            }
        };
        if changed {
            self.storage.notify_folder_change();
        }
    }

    /// Запрашивает полную серверную сверку из интерфейса или после сомнительной команды.
    pub fn retry(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), FolderError> {
        auth.with_active_generation(owner, generation, || {
            self.storage.request_folder_refresh(owner, None)?;
            self.update_refresh_failure(owner, generation, false);
            self.refresh.retry_signal(owner).send_replace(());
            Ok::<_, StorageError>(())
        })??;
        Ok(())
    }
}

/// Дожидается готовности журнала и сверяет папки с ограниченной частотой запросов.
pub(super) async fn run(
    source: &MessengerSource,
    sync: Arc<Sync>,
    session: SessionSnapshot,
    mut ready: watch::Receiver<bool>,
) {
    let folders = source.folders(sync.storage().clone());
    let catalog = source.catalog(sync.storage().clone());
    let auth = sync.auth();
    let mut changes = folders.subscribe();
    let mut retries = folders.refresh.retry_signal(&session.context).subscribe();
    let mut refresh_on_start = true;
    let mut retry_delay = INITIAL_RETRY;
    loop {
        let online = *ready.borrow_and_update();
        if !online {
            if ready.changed().await.is_err() {
                return;
            }
            retry_delay = INITIAL_RETRY;
            continue;
        }
        changes.borrow_and_update();
        retries.borrow_and_update();
        let (folders_result, catalog_result) = tokio::select! {
            biased;
            result = ready.changed() => {
                if result.is_err() { return; }
                continue;
            }
            result = async {
                tokio::join!(
                    refresh_folders(&folders, auth, &session, &mut refresh_on_start),
                    catalog.refresh_if_needed(auth, &session),
                )
            } => result,
        };

        let _ = auth.with_active_generation(&session.context, session.generation, || {
            folders.update_refresh_failure(
                &session.context,
                session.generation,
                folders_result.is_err(),
            );
        });
        let folders_result =
            folders_result.inspect_err(|error| log::warn!("Не удалось сверить папки: {error}"));
        let catalog_result = catalog_result
            .inspect_err(|error| log::warn!("Не удалось сверить каталог для папок: {error}"));
        let pause = match (folders_result, catalog_result) {
            (Ok(folders_worked), Ok(catalog_worked)) => {
                retry_delay = INITIAL_RETRY;
                // За один проход обрабатываем одну область, чтобы объединять частые события.
                (folders_worked || catalog_worked).then_some(BATCH_DELAY)
            }
            _ => {
                let pause = retry_delay;
                retry_delay = (retry_delay * 2).min(MAX_RETRY);
                Some(pause)
            }
        };
        tokio::select! {
            result = ready.changed() => if result.is_err() { return; },
            result = retries.changed() => if result.is_err() { return; },
            result = changes.changed(), if pause.is_none() => if result.is_err() { return; },
            () = sleep(pause.unwrap_or_default()), if pause.is_some() => {}
        }
    }
}

/// Сверяет одну ожидающую область и записывает ответ только в её исходной ревизии.
async fn refresh_folders(
    folders: &Folders,
    auth: &Auth,
    session: &SessionSnapshot,
    refresh_on_start: &mut bool,
) -> Result<bool, FolderError> {
    let owner = &session.context;
    if *refresh_on_start {
        auth.with_active_generation(owner, session.generation, || {
            folders.storage.request_folder_refresh(owner, None)
        })??;
        *refresh_on_start = false;
    }
    let Some(plan) = folders.storage.folder_refresh_plan(owner)? else {
        return Ok(false);
    };
    let rows = match plan.folder_id() {
        Some(id) => folders
            .fetch_one(auth, session, id)
            .await?
            .into_iter()
            .collect(),
        None => folders.fetch_all(auth, session).await?,
    };
    let applied = auth.with_active_generation(owner, session.generation, || {
        folders.storage.save_folder_refresh(owner, &plan, rows)
    })??;
    log::debug!(
        "Сверка папок: область={}, запись={}",
        if plan.folder_id().is_some() {
            "папка"
        } else {
            "список"
        },
        applied
    );
    Ok(true)
}
