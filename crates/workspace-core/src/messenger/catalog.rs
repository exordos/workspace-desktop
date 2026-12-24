//! Загружает каталог Messenger и хранит последний полный снимок по аккаунту и проекту.
//! Сначала описаны данные для окна, затем загрузка и разбор ответов сервера.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, Weak},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{Auth, AuthError, Service, SessionSnapshot},
    context::{OwnerContext, SessionGeneration},
    runtime::SourceError,
    storage::{HistoryTime, Storage, StorageError},
    sync::Sync,
};

use super::MessengerSource;
use super::rest::{RestClient, STREAMS_PATH, TOPICS_PATH};

#[cfg(test)]
mod latest_tests;
mod preview;
pub(crate) use preview::SidebarPreviews;
pub use preview::{
    MessagePreview, PreviewPart, ProtectedSidebarSummary, SidebarKeyServiceKind, SidebarPreview,
    SidebarPreviewBody,
};

const USERS_PATH: &str = "/api/workspace/v1/users/";

/// Разговор и его темы для списка чатов.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Chat {
    pub id: Uuid,           // Идентификатор разговора.
    pub name: String,       // Название канала или имя собеседника.
    pub direct: bool,       // У разговора один собеседник или это чат с собой.
    pub topics: Vec<Topic>, // Доступные темы разговора.
    #[serde(default)]
    pub metadata: ChatMetadata, // Сведения для строки разговора и переходов.
}

/// Тема разговора в списке чатов.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Topic {
    pub id: Uuid,     // Идентификатор темы.
    pub name: String, // Название темы.
    #[serde(default)]
    pub metadata: TopicMetadata, // Сведения для вложенной строки.
}

/// Сведения о разговоре из каталога и справочника собеседников.
#[derive(Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ChatMetadata {
    pub default_topic_id: Option<Uuid>, // Доступная тема по умолчанию, если сервер её указал.
    pub native_markdown: bool,          // Сервер подтвердил обычный нативный разговор.
    pub direct_peer_id: Option<Uuid>,   // Собеседник в личном чате.
    pub direct_peer_username: Option<String>, // Имя учётной записи собеседника для поиска.
    pub direct_peer_email: Option<String>, // Доступный адрес собеседника для поиска.
    pub avatar_file_id: Option<Uuid>,   // Фото разговора или собеседника на сервере Workspace.
    pub last_message_id: Option<Uuid>,  // UUID последнего известного сообщения разговора.
    #[serde(skip)]
    pub preview: Option<SidebarPreview>, // Превью того же сообщения для текущего входа.
    pub color: Option<u32>,             // Цвет в формате RGB, заданный сервером.
    pub invite_only: bool,              // Вступление в канал требует приглашения.
    pub encrypted: Option<bool>,        // Подтверждённое сервером шифрование канала.
    pub notification_mode: Option<String>, // Режим уведомлений из ответа сервера.
    pub unread_count: Option<u64>,      // Все непрочитанные сообщения, если известны.
    pub active_unread_count: Option<u64>, // Непрочитанные, влияющие на уведомления.
    pub passive_unread_count: Option<u64>, // Остальные непрочитанные сообщения.
}

/// Сведения о состоянии темы, полученные вместе со списком тем.
#[derive(Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct TopicMetadata {
    pub is_done: bool,                 // Тема завершена.
    pub is_default: bool,              // Тема используется по умолчанию в своём канале.
    pub color: Option<u32>,            // Цвет темы в формате RGB, если его вернул сервер.
    pub last_message_id: Option<Uuid>, // UUID последнего известного сообщения темы.
    pub updated_at: Option<String>,    // Нормализованное время обновления темы в UTC.
    #[serde(skip)]
    pub preview: Option<SidebarPreview>, // Превью того же сообщения для текущего входа.
    pub notification_mode: Option<String>, // Режим уведомлений темы из ответа сервера.
    pub unread_count: Option<u64>,     // Все непрочитанные сообщения, если известны.
    pub active_unread_count: Option<u64>, // Непрочитанные, влияющие на уведомления.
    pub passive_unread_count: Option<u64>, // Остальные непрочитанные сообщения.
}

impl Chat {
    /// Показывает, что в снимке есть обычный разговор с возможным назначением пересылки.
    pub fn can_offer_forward_target(&self) -> bool {
        self.metadata.native_markdown
            && (self.direct || self.topics.iter().any(|topic| !topic.metadata.is_done))
    }

    /// Группирует открытые, приглушённые и завершённые темы по активности для списка тем.
    pub fn topics_in_sidebar_order(&self, unread_first: bool) -> Vec<&Topic> {
        let parent_muted = self.metadata.notification_mode.as_deref() == Some("muted");
        let mut topics: Vec<_> = self.topics.iter().collect();
        topics.sort_by_key(|&topic| {
            let metadata = &topic.metadata;
            let muted = match metadata.notification_mode.as_deref() {
                Some("mute") => true,
                Some("default") | None => parent_muted,
                _ => false,
            };
            let group = if metadata.is_done { 2 } else { u8::from(muted) };
            let unread =
                unread_first && group == 0 && metadata.active_unread_count.unwrap_or(0) > 0;
            let activity = topic
                .confirmed_preview()
                .map(|message| message.created_at.as_str())
                .or(metadata.updated_at.as_deref());
            (group, Reverse(unread), Reverse(activity))
        });
        topics
    }
}

impl Topic {
    /// Возвращает превью только для точного последнего сообщения этой темы.
    pub fn confirmed_preview(&self) -> Option<&SidebarPreview> {
        self.metadata.preview.as_ref().filter(|preview| {
            preview.topic_id == self.id && Some(preview.message_id) == self.metadata.last_message_id
        })
    }
}

/// Абсолютные серверные счётчики одной строки каталога.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogCounts {
    pub stream_id: Uuid,        // Канал или личный разговор.
    pub topic_id: Option<Uuid>, // Тема. None означает весь разговор.
    pub total: u32,             // Все непрочитанные сообщения.
    pub active: u32,            // Непрочитанные, влияющие на уведомления.
    pub passive: u32,           // Остальные непрочитанные сообщения.
}

/// Две части каталога для режима «Новые чаты и каналы».
#[derive(Debug, Eq, PartialEq)]
pub struct NewChatCatalog {
    pub active: Vec<Chat>, // Активные лички и каналы, где сервер подтвердил членство.
    pub archived: Vec<Chat>, // Архивные лички и каналы с доступными темами.
}

/// Причина, по которой список чатов не удалось обновить.
#[derive(Debug, Error)]
pub enum CatalogError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Сессия не смогла выдать токен или завершилась.
    #[error(transparent)]
    Source(#[from] SourceError), // Сервер не вернул полный список.
    #[error(transparent)]
    Storage(#[from] StorageError), // Ошибка записи полного снимка.
    #[error("the archive restore was rejected with HTTP {0}")]
    RestoreRejected(u16), // Сервер отклонил восстановление.
    #[error("the archive restore is not confirmed")]
    RestoreUnconfirmed, // Сервер мог принять команду, но не вернул пригодный снимок.
}

/// Загружает чаты и темы через REST и сохраняет их в SQLite.
pub struct Catalog {
    rest: Arc<RestClient>,            // HTTP-клиент Messenger с настройками TLS.
    storage: Arc<Storage>,            // База, в которой лежит последний полный снимок.
    refresh_gates: Arc<RefreshGates>, // Набор загрузок, общий для Bootstrap и фоновой сверки.
}

/// Слабые ссылки на блокировки загрузки для каждого владельца.
pub(super) type RefreshGates = Mutex<HashMap<OwnerContext, Weak<tokio::sync::Mutex<()>>>>;

impl MessengerSource {
    /// Возвращает последнее подтверждённое каталогом шифрование для показа интерфейса.
    /// Команды отдельно проверяют актуальный режим и права на сервере.
    pub fn cached_chat_encryption(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
    ) -> Option<bool> {
        sync.auth()
            .with_active_generation(owner, generation, || sync.storage().chat_catalog(owner))
            .ok()?
            .ok()??
            .into_iter()
            .find(|chat| chat.id == stream_id)?
            .metadata
            .encrypted
    }

    /// Читает доступные входу разговоры, отдельно выделяя архив.
    pub async fn new_chat_catalog(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<NewChatCatalog, CatalogError> {
        let catalog = self.catalog(sync.storage().clone());
        let gate = catalog.refresh_gate(owner);
        let _loading = gate.lock().await;
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let revision = catalog.storage.catalog_revision(owner)?;
        let result = catalog.fetch(owner, &token, true).await;
        // Если журнал отозвал доступ во время GET, поздний каталог нельзя передать окну.
        auth.with_active_generation(owner, generation, || {
            if catalog.storage.catalog_revision(owner)? != revision {
                return Err(StorageError::StaleCatalog);
            }
            Ok(())
        })??;
        Ok(result?)
    }

    /// Восстанавливает доступный архивный разговор и запрашивает сверку каталога и папок.
    pub async fn restore_archived_chat(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
    ) -> Result<(), CatalogError> {
        if stream_id.is_nil() {
            return Err(SourceError::InvalidResponse.into());
        }
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let archived = self.rest.chat_is_archived(owner, &token, stream_id).await?;
        auth.with_active_generation(owner, generation, || ())?;
        if archived {
            match self.rest.restore_chat(owner, &token, stream_id).await {
                Err(CatalogError::RestoreUnconfirmed) => {
                    auth.with_active_generation(owner, generation, || ())?;
                    if !matches!(
                        self.rest.chat_is_archived(owner, &token, stream_id).await,
                        Ok(false)
                    ) {
                        return Err(CatalogError::RestoreUnconfirmed);
                    }
                }
                result => result?,
            }
        }
        auth.with_active_generation(owner, generation, || {
            sync.storage().request_catalog_and_folder_refresh(owner)
        })??;
        Ok(())
    }
}

impl Catalog {
    /// Использует HTTP-клиент мессенджера и общую базу приложения.
    pub(super) fn new(
        rest: Arc<RestClient>,
        storage: Arc<Storage>,
        refresh_gates: Arc<RefreshGates>,
    ) -> Self {
        Self {
            rest,
            storage,
            refresh_gates,
        }
    }

    /// Читает предыдущий снимок для показа при сетевом сбое.
    pub(crate) fn cached(&self, owner: &OwnerContext) -> Result<Option<Vec<Chat>>, StorageError> {
        self.storage.chat_catalog(owner)
    }

    /// Подписывает загрузчик на изменения каталога после фиксации событий.
    pub(crate) fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.storage.catalog_changes()
    }

    /// Будит загрузчик, когда курсор журнала впервые становится известен.
    pub(crate) fn checkpoints(&self) -> tokio::sync::watch::Receiver<u64> {
        self.storage.catalog_checkpoints()
    }

    /// Определяет, нужен ли список, уже учитывающий исходную позицию журнала.
    pub(crate) fn needs_reconciliation(&self, owner: &OwnerContext) -> Result<bool, StorageError> {
        self.storage.needs_catalog_reconciliation(owner)
    }

    /// Передаёт снимки обработчику, пока отзыв доступа не может изменить базу.
    pub(crate) fn with_snapshots<T>(
        &self,
        owners: &[OwnerContext],
        previews: &HashMap<OwnerContext, SidebarPreviews>,
        publish: impl FnOnce(Vec<Option<Vec<Chat>>>) -> T,
    ) -> Result<T, StorageError> {
        self.storage.with_catalog_snapshots(owners, |snapshots| {
            publish(
                owners
                    .iter()
                    .zip(snapshots)
                    .map(|(owner, snapshot)| {
                        snapshot.map(|mut snapshot| {
                            preview::attach(
                                owner,
                                &mut snapshot.chats,
                                &snapshot.messages,
                                previews.get(owner),
                            );
                            snapshot.chats
                        })
                    })
                    .collect(),
            )
        })
    }

    /// Обновляет каталог только для поколения, которое запросило загрузку.
    pub(crate) async fn refresh(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
    ) -> Result<Vec<Chat>, CatalogError> {
        let gate = self.refresh_gate(&session.context);
        let _loading = gate.lock().await;
        loop {
            match self.refresh_locked(auth, session).await {
                // Папки или сброс журнала могли запросить новый каталог во время загрузки.
                Err(CatalogError::Storage(StorageError::StaleCatalog))
                    if self.storage.catalog_needs_refresh(&session.context)? => {}
                result => return result,
            }
        }
    }

    /// После другой загрузки проверяет, осталась ли работа для фоновой сверки.
    pub(super) async fn refresh_if_needed(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
    ) -> Result<bool, CatalogError> {
        let gate = self.refresh_gate(&session.context);
        let _loading = gate.lock().await;
        if !self.storage.catalog_needs_refresh(&session.context)? {
            return Ok(false);
        }
        match self.refresh_locked(auth, session).await {
            Ok(_) | Err(CatalogError::Storage(StorageError::StaleCatalog)) => Ok(true),
            Err(error) => Err(error),
        }
    }

    /// Возвращает общую блокировку загрузки этого владельца, не удерживая чужие аккаунты.
    fn refresh_gate(&self, owner: &OwnerContext) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self
            .refresh_gates
            .lock()
            .expect("блокировки загрузки каталога");
        gates.retain(|_, gate| gate.strong_count() != 0);
        if let Some(gate) = gates.get(owner).and_then(Weak::upgrade) {
            return gate;
        }
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        gates.insert(owner.clone(), Arc::downgrade(&gate));
        gate
    }

    /// Читает полный каталог и сохраняет его, пока действуют исходные сессия и ревизия.
    async fn refresh_locked(
        &self,
        auth: &Auth,
        session: &SessionSnapshot,
    ) -> Result<Vec<Chat>, CatalogError> {
        let owner = &session.context;
        let revision = self.storage.catalog_revision(owner)?;
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, session.generation)
            .await?;
        // Позиция журнала до запроса — нижняя граница событий, которые учёл REST.
        let fence = self.storage.cursor(owner, super::SOURCE_ID)?;
        let chats = self.fetch(owner, &token, false).await?.active;
        let snapshot = serde_json::to_string(&chats).map_err(StorageError::from)?;
        auth.with_active_generation(owner, session.generation, || {
            self.storage
                .save_chat_catalog(owner, &snapshot, revision, fence.as_ref())
        })??;
        Ok(chats)
    }

    /// Загружает разговоры и темы, проверяет их владельца и отделяет архив от активных чатов.
    async fn fetch(
        &self,
        owner: &OwnerContext,
        token: &str,
        include_archive: bool,
    ) -> Result<NewChatCatalog, SourceError> {
        let streams_path = format!("{STREAMS_PATH}/");
        let topics_path = format!("{TOPICS_PATH}/");
        let (streams, topics): (Vec<WireChat>, Vec<WireTopic>) = tokio::try_join!(
            self.rest.collection(owner, token, &streams_path),
            self.rest.collection(owner, token, &topics_path),
        )?;
        let project = owner
            .project_id
            .parse::<Uuid>()
            .map_err(|_| SourceError::InvalidResponse)?;
        let user = owner
            .user_id
            .parse::<Uuid>()
            .map_err(|_| SourceError::InvalidResponse)?;
        if streams
            .iter()
            .any(|chat| chat.project_id != project || chat.user_uuid != user)
            || topics
                .iter()
                .any(|topic| topic.project_id != project || topic.user_uuid != user)
        {
            return Err(SourceError::InvalidResponse);
        }
        let streams: Vec<_> = streams
            .into_iter()
            .filter(|chat| include_archive || !chat.is_archived)
            .collect();
        let users = self.direct_users(owner, token, &streams).await;
        let archived_ids: HashSet<_> = streams
            .iter()
            .filter(|chat| chat.is_archived)
            .map(|chat| chat.uuid)
            .collect();
        let (archived, active) = Self::assemble(streams, topics, &users)
            .into_iter()
            .partition(|chat| archived_ids.contains(&chat.id));
        Ok(NewChatCatalog { active, archived })
    }

    /// Собирает чат из уже проверенных данных сервера и справочника.
    fn assemble(
        streams: Vec<WireChat>,
        topics: Vec<WireTopic>,
        users: &HashMap<Uuid, WireUser>,
    ) -> Vec<Chat> {
        let mut topics_by_chat: HashMap<Uuid, Vec<Topic>> = HashMap::new();
        for topic in topics {
            topics_by_chat
                .entry(topic.stream_uuid)
                .or_default()
                .push(Topic {
                    id: topic.uuid,
                    name: topic.name,
                    metadata: TopicMetadata {
                        is_done: topic.is_done,
                        is_default: topic.is_default,
                        color: topic.color,
                        last_message_id: topic.last_message_uuid,
                        updated_at: topic
                            .updated_at
                            .as_deref()
                            .and_then(HistoryTime::parse)
                            .map(|time| time.as_str().to_owned()),
                        preview: None,
                        notification_mode: topic.notification_mode,
                        unread_count: topic.unread_count,
                        active_unread_count: topic.active_unread_count,
                        passive_unread_count: topic.passive_unread_count,
                    },
                });
        }
        let mut chats: Vec<_> = streams
            .into_iter()
            .map(|chat| {
                let direct = chat.private && chat.direct_user_uuid.is_some();
                let peer_id = chat.direct_user_uuid.filter(|_| direct);
                let peer = peer_id.and_then(|id| users.get(&id));
                let name = peer.map(WireUser::display_name).unwrap_or(chat.name);
                let mut topics = topics_by_chat.remove(&chat.uuid).unwrap_or_default();
                topics.sort_by_cached_key(|topic| (topic.name.to_lowercase(), topic.id));
                let default_topic_id = match chat.default_topic_uuid {
                    Some(id) => topics.iter().find(|topic| topic.id == id),
                    None => topics.iter().find(|topic| topic.metadata.is_default),
                }
                .map(|topic| topic.id);
                for topic in &mut topics {
                    topic.metadata.is_default = Some(topic.id) == default_topic_id;
                }
                Chat {
                    id: chat.uuid,
                    name,
                    direct,
                    topics,
                    metadata: ChatMetadata {
                        default_topic_id,
                        native_markdown: chat
                            .source_name
                            .as_deref()
                            .is_none_or(|source| source == "native")
                            && chat.encryption == Some(serde_json::Value::Bool(false)),
                        direct_peer_id: peer_id,
                        direct_peer_username: peer.map(|profile| profile.username.clone()),
                        direct_peer_email: peer
                            .and_then(|profile| profile.email.as_deref())
                            .map(str::trim)
                            .filter(|email| !email.is_empty())
                            .map(str::to_owned),
                        avatar_file_id: chat
                            .avatar
                            .as_deref()
                            .and_then(crate::directory::avatar_file_id)
                            .or_else(|| {
                                peer.and_then(|profile| profile.avatar.as_deref())
                                    .and_then(crate::directory::avatar_file_id)
                            }),
                        last_message_id: chat.last_message_uuid,
                        preview: None,
                        color: chat.color,
                        invite_only: chat.invite_only,
                        encrypted: chat.encryption.and_then(|value| value.as_bool()),
                        notification_mode: chat.notification_mode,
                        unread_count: chat.unread_count,
                        active_unread_count: chat.active_unread_count,
                        passive_unread_count: chat.passive_unread_count,
                    },
                }
            })
            .collect();
        chats.sort_by_cached_key(|chat| (chat.name.to_lowercase(), chat.id));
        chats
    }

    /// Берёт профили собеседников из справочника. При сбое используются названия разговоров.
    async fn direct_users(
        &self,
        owner: &OwnerContext,
        token: &str,
        streams: &[WireChat],
    ) -> HashMap<Uuid, WireUser> {
        if !streams
            .iter()
            .any(|chat| chat.private && chat.direct_user_uuid.is_some())
        {
            return HashMap::new();
        }
        match self
            .rest
            .collection::<WireUser>(owner, token, USERS_PATH)
            .await
        {
            Ok(users) => users.into_iter().map(|user| (user.uuid, user)).collect(),
            Err(error) => {
                log::warn!("Не удалось загрузить имена собеседников: {error}");
                HashMap::new()
            }
        }
    }
}

/// Поля разговора из REST, нужные для списка и проверки владельца.
#[derive(Deserialize)]
struct WireChat {
    uuid: Uuid,                            // Идентификатор разговора.
    project_id: Uuid,                      // Проект, которому принадлежит разговор.
    user_uuid: Uuid,                       // Пользователь, от имени которого получен разговор.
    name: String,                          // Название, сохранённое на сервере.
    private: bool,                         // Признак личного разговора.
    direct_user_uuid: Option<Uuid>,        // Собеседник. У канала его нет.
    is_archived: bool,                     // Архивный разговор скрыт из основного списка.
    source_name: Option<String>,           // Источник разговора, если сервер его указал.
    encryption: Option<serde_json::Value>, // Явное состояние шифрования от сервера.
    default_topic_uuid: Option<Uuid>,      // Тема по умолчанию, указанная сервером.
    last_message_uuid: Option<Uuid>,       // Последнее сообщение в разговоре.
    avatar: Option<String>,                // Ссылка на фото разговора из того же снимка.
    color: Option<u32>,                    // Цвет разговора в формате RGB.
    #[serde(default)]
    invite_only: bool, // Вступление по приглашению.
    notification_mode: Option<String>,     // Режим уведомлений канала.
    unread_count: Option<u64>,             // Все непрочитанные сообщения.
    active_unread_count: Option<u64>,      // Активные непрочитанные сообщения.
    passive_unread_count: Option<u64>,     // Пассивные непрочитанные сообщения.
}

/// Поля темы из REST, нужные для вложенной строки и проверки владельца.
#[derive(Deserialize)]
struct WireTopic {
    uuid: Uuid,         // Идентификатор темы.
    project_id: Uuid,   // Проект, которому принадлежит тема.
    user_uuid: Uuid,    // Пользователь, от имени которого получена тема.
    stream_uuid: Uuid,  // Разговор, которому принадлежит тема.
    name: String,       // Название темы.
    color: Option<u32>, // Цвет темы в формате RGB.
    #[serde(default)]
    is_done: bool, // Тема завершена.
    #[serde(default)]
    is_default: bool, // Тема используется по умолчанию.
    last_message_uuid: Option<Uuid>, // Последнее сообщение в теме.
    updated_at: Option<String>, // Время изменения темы из REST.
    notification_mode: Option<String>, // Режим уведомлений темы.
    unread_count: Option<u64>, // Все непрочитанные сообщения.
    active_unread_count: Option<u64>, // Активные непрочитанные сообщения.
    passive_unread_count: Option<u64>, // Пассивные непрочитанные сообщения.
}

/// Поля профиля из справочника Workspace, которые нужны для имени собеседника.
#[derive(Deserialize)]
struct WireUser {
    uuid: Uuid,                 // Идентификатор пользователя.
    username: String,           // Имя учётной записи при отсутствии имени и фамилии.
    first_name: Option<String>, // Имя пользователя, если заполнено.
    last_name: Option<String>,  // Фамилия пользователя, если заполнена.
    email: Option<String>,      // Адрес пользователя, доступный в проекте.
    avatar: Option<String>,     // Ссылка на фото из общей загрузки справочника.
}

impl WireUser {
    /// Собирает отображаемое имя собеседника, используя логин при пустом имени.
    fn display_name(&self) -> String {
        let name = [self.first_name.as_deref(), self.last_name.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if name.is_empty() {
            self.username.clone()
        } else {
            name
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{
        bootstrap::{ChatList, ChatListStatus, ChatLists},
        context::{AccountId, SessionGeneration},
        storage::{Cursor, EventWrite, HistoryChange},
    };

    /// Группы важнее активности, а признак непрочитанного влияет только на открытые темы.
    #[test]
    fn sidebar_topic_order_uses_group_and_confirmed_activity() {
        let updated = |day| HistoryTime::parse(&format!("2026-10-{day}T12:00:00Z"));
        let topic = |id, name: &str, mode: &str, is_done, unread, day| Topic {
            id: Uuid::from_u128(id),
            name: name.into(),
            metadata: TopicMetadata {
                is_done,
                notification_mode: Some(mode.into()),
                active_unread_count: Some(unread),
                updated_at: updated(day).map(|time| time.as_str().to_owned()),
                ..Default::default()
            },
        };
        let mut chat = Chat {
            id: Uuid::from_u128(10),
            name: "Канал".into(),
            direct: false,
            topics: vec![
                topic(1, "А завершена", "unmute", true, 5, 28),
                topic(2, "Б открыта", "follow", false, 1, 21),
                topic(3, "М приглушена", "default", false, 9, 29),
                topic(4, "Я открыта", "unmute", false, 0, 20),
            ],
            metadata: ChatMetadata {
                notification_mode: Some("muted".into()),
                ..Default::default()
            },
        };
        let newest = &mut chat.topics[3];
        let message = Uuid::from_u128(11);
        newest.metadata.last_message_id = Some(message);
        newest.metadata.preview = Some(SidebarPreview {
            message_id: message,
            topic_id: newest.id,
            author_id: Uuid::nil(),
            author_name: None,
            created_at: updated(22).unwrap(),
            text: "Последнее сообщение".into(),
        });
        let ids = |chat: &Chat, unread_first| {
            chat.topics_in_sidebar_order(unread_first)
                .iter()
                .map(|topic| topic.id.as_u128())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&chat, false), [4, 2, 3, 1]);
        assert_eq!(ids(&chat, true), [2, 4, 3, 1]);
        chat.topics[3].metadata.last_message_id = None;
        assert_eq!(ids(&chat, false), [2, 4, 3, 1]);
    }

    /// Берёт фото разговора или собеседника из уже загруженных строк и отклоняет внешний URL.
    #[test]
    fn catalog_resolves_workspace_avatars_without_separate_profile_requests() {
        let project = Uuid::from_u128(1);
        let user = Uuid::from_u128(2);
        let peer = Uuid::from_u128(3);
        let channel_file = Uuid::from_u128(4);
        let peer_file = Uuid::from_u128(5);
        let stream = |id, private, direct_user, avatar: String| {
            serde_json::from_value(json!({
                "uuid": Uuid::from_u128(id), "project_id": project, "user_uuid": user,
                "name": "Чат", "private": private, "direct_user_uuid": direct_user,
                "is_archived": false, "avatar": avatar,
            }))
            .unwrap()
        };
        let profile = serde_json::from_value(json!({
            "uuid": peer, "username": "Собеседник", "avatar": format!("urn:image:{peer_file}"),
        }))
        .unwrap();
        let chats = Catalog::assemble(
            vec![
                stream(10, false, None, format!("urn:image:{channel_file}")),
                stream(
                    11,
                    true,
                    Some(peer),
                    "https://external.test/avatar.png".into(),
                ),
                stream(
                    12,
                    false,
                    Some(peer),
                    "https://external.test/avatar.png".into(),
                ),
            ],
            vec![],
            &HashMap::from([(peer, profile)]),
        );
        let avatar = |id| {
            chats
                .iter()
                .find(|chat| chat.id == Uuid::from_u128(id))
                .unwrap()
                .metadata
                .avatar_file_id
        };
        assert_eq!(avatar(10), Some(channel_file));
        assert_eq!(avatar(11), Some(peer_file));
        assert_eq!(avatar(12), None);
    }

    /// Сохраняет обычную и завершённую темы личного чата с отметкой темы по умолчанию.
    #[test]
    fn catalog_retains_personal_topics_and_default() {
        let project = Uuid::from_u128(1);
        let user = Uuid::from_u128(2);
        let peer = Uuid::from_u128(3);
        let stream = Uuid::from_u128(4);
        let general = Uuid::from_u128(5);
        let completed = Uuid::from_u128(6);
        let chat = serde_json::from_value(json!({
            "uuid": stream, "project_id": project, "user_uuid": user,
            "name": "Личный чат", "private": true, "direct_user_uuid": peer,
            "is_archived": false, "default_topic_uuid": general,
        }))
        .unwrap();
        let topics = serde_json::from_value(json!([
            {
                "uuid": completed, "project_id": project, "user_uuid": user,
                "stream_uuid": stream, "name": "Завершённая", "is_done": true,
                "is_default": true, "active_unread_count": 2,
            },
            {
                "uuid": general, "project_id": project, "user_uuid": user,
                "stream_uuid": stream, "name": "Общая",
            },
        ]))
        .unwrap();

        let chats = Catalog::assemble(vec![chat], topics, &HashMap::new());
        let chat = &chats[0];
        assert!(chat.direct);
        assert_eq!(chat.metadata.direct_peer_id, Some(peer));
        assert_eq!(chat.metadata.default_topic_id, Some(general));
        assert_eq!(chat.topics.len(), 2);
        assert_eq!(chat.topics[0].id, completed);
        assert!(chat.topics[0].metadata.is_done);
        assert!(!chat.topics[0].metadata.is_default);
        assert_eq!(chat.topics[0].metadata.active_unread_count, Some(2));
        assert_eq!(chat.topics[1].id, general);
        assert!(chat.topics[1].metadata.is_default);
    }

    /// Снимок, уже ожидающий публикации, перечитывается после отзыва из базы.
    #[test]
    fn publication_reloads_snapshot_committed_before_revocation() {
        let owner = OwnerContext {
            account_id: AccountId("account".into()),
            server: "https://test".into(),
            organization_id: "org".into(),
            project_id: "project".into(),
            user_id: "user".into(),
        };
        let stream = Uuid::from_u128(1);
        let old = vec![Chat {
            id: stream,
            name: "channel".into(),
            direct: false,
            topics: Vec::new(),
            metadata: ChatMetadata::default(),
        }];
        let snapshot = serde_json::to_string(&old).unwrap();
        let storage = Arc::new(Storage::in_memory().unwrap());
        storage
            .save_chat_catalog(
                &owner,
                &snapshot,
                0,
                Some(&Cursor {
                    epoch_generation: "epoch".into(),
                    epoch_version: 0,
                }),
            )
            .unwrap();
        let mut current = ChatLists::new();
        current.insert(
            owner.clone(),
            ChatList {
                generation: SessionGeneration(1),
                chats: Some(Arc::from(old)),
                status: ChatListStatus::Ready,
            },
        );
        storage
            .apply(
                &owner,
                crate::messenger::SOURCE_ID,
                &Cursor {
                    epoch_generation: "epoch".into(),
                    epoch_version: 1,
                },
                EventWrite {
                    history: Some(&HistoryChange::RemoveStream(stream.to_string())),
                    ..EventWrite::default()
                },
            )
            .unwrap();
        let (lists, published) = tokio::sync::watch::channel(ChatLists::new());
        let messenger = crate::messenger::MessengerSource::new().unwrap();
        crate::bootstrap::publish_catalog(
            &messenger.catalog(storage),
            &mut current,
            &HashMap::new(),
            &lists,
        )
        .unwrap();
        assert!(
            published.borrow()[&owner]
                .chats
                .as_ref()
                .unwrap()
                .is_empty()
        );
    }
}
