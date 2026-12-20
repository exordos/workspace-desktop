//! Связывает получение событий с локальной базой.
//! Проверяет сессию перед записью и публикует изменения для оболочки после записи.

use std::{cmp::Ordering, collections::HashSet, path::PathBuf, sync::Arc};

use thiserror::Error;
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

mod fragment_origins;
mod quote_origins;
pub(crate) use fragment_origins::FragmentOriginsPermit;
use fragment_origins::{CommittedOrigins, FragmentOrigins, OriginsPermit};
pub(crate) use quote_origins::QuoteOriginPermit;
use quote_origins::{QuoteOrigin, QuoteOrigins};

use crate::{
    auth::{Auth, AuthError},
    context::{OwnerContext, SessionGeneration},
    directory::AvatarLoads,
    mail::MailChange,
    messenger::{
        details::{AvatarCache, SidebarCache, SidebarChange},
        encryption::fragments::has_protected_draft,
        files::OpenMediaError,
        media::MediaLoads,
        message_actions::{MessageTarget, PollVote},
        quick_reactions::{self, QuickReactionUsage},
        quote::QuoteSourceFence,
        send::{CurrentPlainSendTarget, PlainSendTarget},
    },
    notification_target::{NotificationTarget, NotificationTargetError},
    storage::{
        AvatarEvent, ComposerDraftMatch, ConfirmedEdit, Cursor, DeliveryStatus, DraftAccess,
        DraftOpening, DraftReplies, DraftReply, DraftScope, DraftVersion, DraftWriteOutcome,
        EventReadMarks, EventWrite, FolderChange, HistoryChange, HistoryMessage, HistoryMetadata,
        HistoryPageEdges, HistoryPageGuard, HistoryPageOutcome, HistoryPageTarget,
        HistoryReadFence, HistoryReadGuard, HistoryReadRow, HistoryScope, HistoryStarFence,
        HistoryTime, HistoryWindow, KeyRequestCursor, KeyRequestPage, KeyResponseCursor,
        KeyResponsePage, KeyServicePayload, Message, MessageBody, MessageEditVersion,
        MessagePlacement, OutboxEntry, PlaintextDraft, PollCreationChange, PollPlacementFence,
        PreparedSend, PreparedSendBody, StarCheck, StarConfirmation, StarEvent, Storage,
        StorageError, is_mobile_draft,
        media::{
            MediaCache, MediaCacheError, MediaCachePolicy, MediaClearReport, MediaCopyPage,
            MediaCopyQuery, MediaEstimate, MediaFilter,
        },
    },
};

pub use crate::storage::ApplyOutcome;

/// Версия серверного файла, которую удерживает чтение или декодированное превью.
pub(crate) type ProtectedFilePermit = OriginsPermit<Uuid>;

pub(crate) const MAX_MESSAGE_CHARACTERS: usize = 40_000;

/// Вычисляет UUID размещения из темы и строкового канонического UUID, как Workspace API.
fn public_send_id(topic_id: uuid::Uuid, canonical_id: uuid::Uuid) -> uuid::Uuid {
    uuid::Uuid::new_v5(&topic_id, canonical_id.to_string().as_bytes())
}

#[cfg(test)]
mod send_identity_tests {
    /// Сверяет формулу с контрольным примером Workspace UI.
    #[test]
    fn public_id_matches_workspace_reference() {
        let topic = "00000000-0000-0000-0000-000000000001".parse().unwrap();
        let canonical = "00000000-0000-4000-8000-000000000002".parse().unwrap();
        assert_eq!(
            super::public_send_id(topic, canonical).to_string(),
            "d2919e10-8c62-5b88-89e6-ed7da20fc912"
        );
    }
}

/// Изменение, которое оболочка показывает для одного аккаунта и проекта.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncUpdate {
    pub context: OwnerContext, // Аккаунт и проект, получившие изменение.
    pub generation: SessionGeneration, // Вход, для которого изменение ещё актуально.
    pub change: SyncChange,    // Новое значение счётчика или цель уведомления.
}

/// Изменения после записи в локальную базу.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SyncChange {
    DraftPurgePending, // Локальный черновик закрыт, осталось удалить прежнюю серверную версию.
    Unread(u32),       // Готовое число непрочитанных в папке «Все чаты».
    MessengerReset,    // Кэш очищен. Счётчик неизвестен до снимка с сервера.
    ActivityChanged,   // Полученная отметка или новый снимок счётчиков требует обновить активность.
    MessengerSourceReady, // WebSocket Messenger догнал журнал и готов получать новые события.
    MailChanged(MailChange), // Подтверждённый курсором сигнал перечитать данные почты.
    HistoryMessageCreated {
        scope: HistoryScope,    // Стрим и тема сохранённого сообщения.
        message_id: uuid::Uuid, // UUID новой строки в базе.
    },
    HistoryMessageChanged {
        message_id: Uuid, // UUID исправленной или удалённой строки.
    },
    HistoryMessageReactionsChanged {
        message_id: Uuid, // UUID строки с изменившимися реакциями.
    },
    HistoryMessageStarChanged {
        message_id: Uuid, // Публичный UUID размещения для обновления ленты и списка.
        starred: bool,    // Подтверждённая личная отметка этого владельца.
    },
    StarredActivityChanged, // Совпавший снимок позволяет повторно сверить список отмеченных.
    HistoryReadChanged {
        scope: HistoryScope, // Тема или окно, где изменились сохранённые флаги чтения.
    },
    HistoryReadRevalidate {
        scope: Option<HistoryScope>, // Область неточного события. None, если сервер её не передал.
    },
    QuickReactionUsageChanged, // Подтверждённое добавление обновило общий список быстрых реакций.
    QuoteOriginChanged {
        message_id: Uuid, // UUID оригинала, чья проверенная версия перестала действовать.
    },
    KeyServiceMessage {
        scope: HistoryScope,         // Точные стрим и тема ответа на запрос ключа.
        message_id: Uuid,            // Публичный UUID для авторитетной проверки ответа.
        key_id: Uuid,                // Поколение ключа, о котором сообщило событие.
        recipient_device_id: String, // Устройство, которому адресован ответ.
    },
    HistoryAccessRevoked(HistoryRevocation), // Область, которую больше нельзя показывать.
    MediaFileInvalidated {
        file_id: Uuid, // Файл изменился или удалён, прежнее превью нужно убрать.
    },
    SidebarDetailsChanged {
        stream_id: Uuid, // Стрим, чья открытая панель должна получить обновление.
    },
    AvatarChanged {
        user_id: Uuid, // Пользователь, чей аватар нужно перечитать.
    },
    OutboxChanged {
        scope: HistoryScope, // Исходная тема, очередь которой нужно перечитать.
    },
    IncomingMessage {
        scope: HistoryScope,             // Тема канала или весь стрим личного разговора.
        message_id: String,              // Идентификатор нового сообщения.
        created_at: Option<HistoryTime>, // Серверное время, если снимок его содержит.
    },
}

/// Идентификатор области истории, удалённой по событию мессенджера.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryRevocation {
    Stream(Uuid), // UUID стрима, доступ к которому отозван.
    Topic {
        stream_id: Uuid, // Стрим, включая его окно без фильтра темы.
        topic_id: Uuid,  // Удалённая или отозванная тема.
    },
}

/// Сведения об аватаре пользователя из события справочника.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AvatarUpdate {
    Reference(Option<String>), // Подтверждённая ссылка или явное отсутствие изображения.
    Reconcile,                 // Ссылка неизвестна. Нужно сверить профиль.
}

/// Изменение, которое источник передаёт для сохранения.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    HistoryRead {
        cursor: Cursor,              // Позиция события чтения в журнале.
        flags: Vec<(Uuid, bool)>,    // Публичные UUID и точные флаги из события.
        scope: Option<HistoryScope>, // Стрим или тема, если это известно из снимка.
        revalidate: bool,            // Сервер мог отметить другие сообщения в этой области.
    },
    MessageCreated {
        cursor: Cursor,                      // Позиция, которую сохраняем вместе с сообщением.
        message: Message,                    // Новое сообщение для локальной базы.
        placement: Option<MessagePlacement>, // Стрим и тема из снимка.
        metadata: Option<HistoryMetadata>,   // Автор и время, если снимок пригоден для истории.
        read: Option<bool>,                  // Флаг чтения владельца в снимке.
    },
    IncomingMessage {
        cursor: Cursor,      // Позиция нового события после готовности WebSocket.
        message: Message,    // Входящее непрочитанное сообщение для локальной базы.
        scope: HistoryScope, // Область, подтверждённая для уведомления.
        placement: Option<MessagePlacement>, // Стрим и тема из снимка.
        metadata: Option<HistoryMetadata>, // Автор и время, если снимок пригоден для истории.
        read: Option<bool>,  // Флаг чтения владельца в снимке.
    },
    HistoryChanged {
        cursor: Cursor,        // Позиция изменения в журнале.
        change: HistoryChange, // Правка, удаление или отзыв доступа.
    },
    OwnMessageReactionChanged {
        cursor: Cursor,   // Позиция события реакции в журнале.
        message_id: Uuid, // Публичный UUID размещения.
        emoji: String,    // Ключ эмодзи из ответа сервера.
        selected: bool,   // Есть ли реакция после события.
    },
    SidebarChanged {
        cursor: Cursor,        // Позиция в общем журнале Workspace.
        change: SidebarChange, // Изменение профиля, стрима, темы или состава.
    },
    UserUpdated {
        cursor: Cursor,                      // Позиция снимка пользователя в журнале.
        user_id: Uuid,                       // UUID пользователя, чей профиль изменился.
        avatar: AvatarUpdate,                // Подтверждённая ссылка или запрос сверки аватара.
        sidebar: Option<Box<SidebarChange>>, // Снимок правой панели, если его удалось прочитать.
    },
    FileDeleted {
        cursor: Cursor, // Позиция удаления в журнале Workspace.
        file_id: Uuid,  // UUID файла, на который мог ссылаться профиль.
    },
    FileUpdated {
        cursor: Cursor, // Позиция изменения метаданных в журнале Workspace.
        file_id: Uuid,  // UUID файла, сохранённые сведения о котором устарели.
    },
    MailChanged {
        cursor: Cursor,     // Позиция почтового события в общем журнале Workspace.
        change: MailChange, // UUID затронутого ресурса и возможные связи со снимком.
    },
    UnreadChanged {
        cursor: Cursor, // Позиция события обновления папки в журнале.
        count: u32,     // Новый счётчик папки «Все чаты».
    },
    FolderChanged {
        cursor: Cursor,                      // Позиция изменения в журнале.
        change: FolderChange,                // Удаление или область, которую нужно сверить.
        sidebar: Option<Box<SidebarChange>>, // Сведения сайдбара из снимка стрима, если он полный.
    },
    CatalogCountsChanged {
        cursor: Cursor, // Позиция события со снимком счётчиков.
        counts: crate::messenger::catalog::CatalogCounts, // Абсолютные значения канала или темы.
        folder: Option<FolderChange>, // Проверка появления или восстановления канала из того же события.
        sidebar: Option<Box<SidebarChange>>, // Сведения сайдбара из того же серверного снимка.
        revalidate_read: bool,        // Ручное чтение может затронуть строки окна.
    },
    UnreadBaseline {
        cursor: Cursor, // Позиция сервера перед чтением счётчика. Курсор сообщений не меняется.
        count: u32,     // Счётчик, загруженный отдельным запросом при подключении.
    },
    SourceReady(Cursor), // WebSocket готов, но отдельный снимок счётчика недоступен.
    Checkpoint(Cursor),  // Новая позиция чтения без сообщения.
}

impl Event {
    /// Возвращает позицию, до которой нужно продвинуть чтение после записи.
    pub fn cursor(&self) -> &Cursor {
        match self {
            Self::MessageCreated { cursor, .. }
            | Self::IncomingMessage { cursor, .. }
            | Self::HistoryChanged { cursor, .. }
            | Self::OwnMessageReactionChanged { cursor, .. }
            | Self::SidebarChanged { cursor, .. }
            | Self::UserUpdated { cursor, .. }
            | Self::FileDeleted { cursor, .. }
            | Self::FileUpdated { cursor, .. }
            | Self::MailChanged { cursor, .. }
            | Self::UnreadChanged { cursor, .. }
            | Self::FolderChanged { cursor, .. }
            | Self::CatalogCountsChanged { cursor, .. }
            | Self::UnreadBaseline { cursor, .. }
            | Self::HistoryRead { cursor, .. }
            | Self::SourceReady(cursor)
            | Self::Checkpoint(cursor) => cursor,
        }
    }

    /// Возвращает сообщение, если оно есть в событии.
    pub fn message(&self) -> Option<&Message> {
        match self {
            Self::MessageCreated { message, .. } | Self::IncomingMessage { message, .. } => {
                Some(message)
            }
            _ => None,
        }
    }
}

/// Разрешение записать страницу, запрошенную в действующей сессии.
#[derive(Debug)]
pub struct HistoryRequest {
    owner: OwnerContext,           // Владелец, для которого запросили страницу.
    generation: SessionGeneration, // Поколение сессии на момент запроса.
    guard: HistoryPageGuard,       // Версия кэша и края окна перед запросом.
}

impl HistoryRequest {
    /// Возвращает маркер, если страница продолжает существующее окно.
    pub fn marker(&self) -> Option<&str> {
        self.guard.marker()
    }

    /// Запоминает точное серверное подтверждение для UUID со старой отметкой.
    pub(crate) fn verify_legacy_encrypted_message(&mut self, id: Uuid) {
        self.guard.verify_legacy_encrypted_message(id);
    }
}

/// Причина, по которой событие не удалось обработать.
#[derive(Debug, Error)]
pub enum SyncError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Ошибка проверки действующей сессии.
    #[error(transparent)]
    Storage(#[from] StorageError), // Ошибка локального хранилища.
}

/// Причина отказа подготовки снимка отправки.
#[derive(Debug, Error)]
pub enum PrepareSendError {
    #[error(transparent)]
    Sync(#[from] SyncError), // Сессия недействительна или база недоступна.
    #[error("the generated message identifier is already in use")]
    IdCollision, // Случайный UUID уже занят: исходная запись осталась без изменений.
    #[error("a message must contain non-whitespace text up to 40000 Unicode code points")]
    InvalidText, // Пустой текст или превышение лимита Workspace.
    #[error("close the code block before the next quote")]
    OpenQuoteCodeFence, // Ограда ответа захватит следующую цитату.
    #[error("the forwarded message or its scope changed before queuing")]
    SourceChanged, // Исходная строка изменилась или отозван доступ к чату.
}

/// Версии оригиналов и областей, которые должны оставаться доступными до записи пересылки.
pub(crate) struct ForwardPermit<'a> {
    pub originals: &'a [(HistoryMessage, QuoteSourceFence)], // Тела и ревизии проверенных оригиналов.
    pub streams: &'a FragmentOriginsPermit, // Разрешения чатов источников и получателя.
    pub destination_revision: i64,          // Версия доступа к точной теме назначения.
}

/// Дополнительные условия, проверяемые под блокировкой Auth при записи тела.
enum SendPermit<'a> {
    Plain(&'a DraftAccess, ComposerDraftMatch<'a>), // Ревизия темы и снимок редактора.
    Reply(
        &'a DraftAccess,
        ComposerDraftMatch<'a>,
        &'a crate::messenger::quote::PlainReplySource,
    ), // Исходная строка и её ревизия.
    Replies(
        &'a DraftAccess,
        Option<&'a DraftReplies>,
        &'a [crate::messenger::quote::PlainReplySource],
    ), // Проверенные источники цитат.
    Forward(ForwardPermit<'a>), // Ревизии исходных сообщений и назначения пересылки.
}

/// Проверяет право сессии на запись и передаёт события в хранилище.
pub struct Sync {
    pub(crate) avatar_cache: AvatarCache, // Временные файлы аватаров по владельцу и сессии.
    pub(crate) avatar_loads: AvatarLoads, // Общие запросы аватаров по UUID пользователя.
    pub(crate) sidebar_cache: SidebarCache, // Временные снимки панелей на время сессии.
    auth: Auth,                           // Авторизация для проверки владельца и поколения сессии.
    storage: Arc<Storage>,                // Общая локальная база сообщений, позиций и счётчиков.
    updates: broadcast::Sender<SyncUpdate>, // Канал изменений. Оформление окна получает их после записи.
    star_checks: watch::Sender<()>, // Будит фоновую сверку личных отметок после записи курсора.
    fragment_origins: FragmentOrigins, // Версии доступа исходных чатов открытых фрагментов.
    quote_origins: QuoteOrigins,    // Проверенные версии исходников защищённых цитат.
    protected_files: CommittedOrigins<Uuid>, // Проверенные версии серверных файлов по владельцу.
    media_cache: Option<MediaCache>, // Дисковые копии вложений, если профиль указал каталог.
    media_authority: Arc<()>,       // Отличает допуск этого экземпляра от другого профиля.
    media_updates: watch::Sender<()>, // Сигнал повторно проверить незавершённое чтение.
    pub(crate) media_loads: MediaLoads, // Одна работа на вложение и поколение сессии.
}

impl Sync {
    /// Создаёт синхронизацию с указанной авторизацией и базой.
    pub fn new(auth: Auth, storage: Arc<Storage>) -> Self {
        Self {
            auth,
            storage,
            sidebar_cache: SidebarCache::default(),
            avatar_cache: AvatarCache::default(),
            avatar_loads: AvatarLoads::default(),
            updates: broadcast::channel(128).0,
            star_checks: watch::channel(()).0,
            fragment_origins: FragmentOrigins::default(),
            quote_origins: QuoteOrigins::default(),
            protected_files: CommittedOrigins::default(),
            media_cache: None,
            media_authority: Arc::new(()),
            media_updates: watch::channel(()).0,
            media_loads: MediaLoads::default(),
        }
    }

    /// Открывает кэш вложений профиля рядом с переданной базой.
    pub fn with_media_cache(
        auth: Auth,
        storage: Arc<Storage>,
        root: PathBuf,
        policy: MediaCachePolicy,
    ) -> Result<Self, MediaCacheError> {
        let cache = MediaCache::new(storage.clone(), root, policy)?;
        Ok(Self {
            media_cache: Some(cache),
            ..Self::new(auth, storage)
        })
    }

    /// Даёт файловому модулю доступ к копиям того же профиля.
    pub(crate) fn media_cache(&self) -> Option<&MediaCache> {
        self.media_cache.as_ref()
    }

    /// Возвращает идентичность профиля для непрозрачного допуска к медиа.
    pub(crate) fn media_authority(&self) -> &Arc<()> {
        &self.media_authority
    }

    /// Даёт выполняющимся загрузкам сигнал перечитать границы доступа после фиксации.
    pub(crate) fn media_changes(&self) -> watch::Receiver<()> {
        self.media_updates.subscribe()
    }

    /// Уведомляет загрузки об изменении проекции и запускает фоновую очистку.
    pub(crate) fn note_media_change(&self) {
        self.media_updates.send_replace(());
    }

    /// Убирает отозванные байты и повторяет вытеснение после закрытия читателей.
    pub(crate) async fn run_media_cleanup(&self) {
        let Some(cache) = self.media_cache() else {
            return std::future::pending::<()>().await;
        };
        let mut changes = self.media_changes();
        let mut retry = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            tokio::select! {
                delta = changes.changed() => {
                    if delta.is_err() {
                        return;
                    }
                }
                _ = retry.tick() => {}
            }
            let cache = cache.clone();
            let removed = tokio::task::spawn_blocking(move || cache.enforce_budget()).await;
            if let Ok(Err(error)) = removed {
                log::warn!("Не удалось убрать отозванную копию вложения: {error}");
            }
        }
    }

    /// Возвращает страницу локальных копий только для действующего входа.
    pub fn list_media_copies(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        query: MediaCopyQuery,
    ) -> Result<MediaCopyPage, OpenMediaError> {
        let cache = self.media_cache().ok_or(OpenMediaError::Unconfigured)?;
        Ok(self
            .auth
            .with_active_generation(owner, generation, || cache.list(owner, query))??)
    }

    /// Подсчитывает место по выбранным копиям действующего входа.
    pub fn estimate_media(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        filter: &MediaFilter,
    ) -> Result<MediaEstimate, OpenMediaError> {
        let cache = self.media_cache().ok_or(OpenMediaError::Unconfigured)?;
        Ok(self
            .auth
            .with_active_generation(owner, generation, || cache.estimate(owner, filter))??)
    }

    /// Сразу отзывает выдачу выбранных копий, затем пытается освободить их место.
    pub fn clear_media(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        filter: &MediaFilter,
    ) -> Result<MediaClearReport, OpenMediaError> {
        let cache = self.media_cache().ok_or(OpenMediaError::Unconfigured)?;
        let candidates = self
            .auth
            .with_active_generation(owner, generation, || cache.begin_clear(owner, filter))??;
        self.note_media_change();
        let report = cache.finish_clear(candidates)?;
        let operation = Uuid::new_v4();
        log::debug!(
            "Очистка кэша вложений: op_id={operation} freed_bytes={} pending_bytes={}",
            report.freed_bytes,
            report.pending_bytes
        );
        Ok(report)
    }

    /// Даёт фоновой задаче доступ к авторизации и состояниям сессий.
    pub(crate) fn auth(&self) -> &Auth {
        &self.auth
    }

    /// Даёт фоновым обработчикам тот же профиль, в который пишутся события.
    pub(crate) fn storage(&self) -> &Arc<Storage> {
        &self.storage
    }

    /// Возвращает последнюю записанную позицию источника для владельца.
    pub fn cursor(&self, owner: &OwnerContext, source: &str) -> Result<Option<Cursor>, SyncError> {
        Ok(self.storage.cursor(owner, source)?)
    }

    /// Возвращает сохранённый счётчик. `None` означает, что сервер его ещё не прислал.
    pub fn unread(&self, owner: &OwnerContext) -> Result<Option<u32>, SyncError> {
        Ok(self.storage.unread(owner)?)
    }

    /// Загружает историю популярности для действующего входа.
    pub fn quick_reaction_usage(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<QuickReactionUsage, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let first_day = quick_reactions::first_day(quick_reactions::utc_day());
            Ok(self.storage.quick_reaction_usage(owner, first_day)?)
        })?
    }

    /// Учитывает подтверждённое добавление и обновляет общий список у открытых разговоров.
    pub(crate) fn record_quick_reaction(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        emoji: &str,
    ) -> Result<(), SyncError> {
        let today = quick_reactions::utc_day();
        self.auth.with_active_generation(owner, generation, || {
            self.storage.record_quick_reaction(
                owner,
                quick_reactions::first_day(today),
                today,
                &quick_reactions::canonical_reaction_name(emoji),
            )?;
            self.publish(owner, generation, SyncChange::QuickReactionUsageChanged);
            Ok(())
        })?
    }

    /// Сбрасывает данные источника, пока поколение сессии имеет право на запись.
    pub(crate) fn reset_source(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        source: &str,
    ) -> Result<(), SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            if source == crate::messenger::SOURCE_ID {
                self.quote_origins.commit_matching(
                    owner,
                    || {
                        self.fragment_origins.commit(
                            owner,
                            None,
                            || self.storage.reset_source(owner, source),
                            |_| true,
                        )
                    },
                    |_, _, _| true,
                )?;
                self.sidebar_cache
                    .invalidate(owner, generation, None, false);
                self.note_media_change();
                self.publish(owner, generation, SyncChange::MessengerReset);
            } else {
                self.storage.reset_source(owner, source)?;
            }
            Ok(())
        })?
    }

    /// Снимает версии доступа до авторитетной проверки исходных чатов.
    pub(crate) fn prepare_fragment_origins(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        streams: &[Uuid],
    ) -> Result<FragmentOriginsPermit, AuthError> {
        self.auth.with_active_generation(owner, generation, || {
            self.fragment_origins.capture(owner, streams)
        })
    }

    /// Запоминает оригинал после проверки в той же блокировке авторизации, что и запись истории.
    pub(crate) fn capture_quote_origin(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        original: &HistoryMessage,
    ) -> Option<QuoteOriginPermit> {
        let (permit, revoked) =
            self.quote_origins
                .capture(owner, generation, QuoteOrigin::from_message(original));
        if revoked {
            self.note_media_change();
            self.publish(
                owner,
                generation,
                SyncChange::QuoteOriginChanged {
                    message_id: original.id,
                },
            );
        }
        permit
    }

    /// Закрепляет проверенную версию файла под той же блокировкой Auth, что и запись событий.
    pub(crate) fn capture_protected_file(
        &self,
        owner: &OwnerContext,
        file_id: Uuid,
    ) -> ProtectedFilePermit {
        self.protected_files.capture(owner, &[file_id])
    }

    /// Фиксирует условия записи до сетевого запроса. Доступ к стриму или теме проверяет вызывающий модуль.
    pub fn prepare_history_page(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        target: HistoryPageTarget,
    ) -> Result<Option<HistoryRequest>, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            Ok(self
                .storage
                .prepare_history_page(owner, scope, target)?
                .map(|guard| HistoryRequest {
                    owner: owner.clone(),
                    generation,
                    guard,
                }))
        })?
    }

    /// Сохраняет текущую версию чтения и отзыва для новой серверной отметки.
    pub(crate) fn history_read_revision(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<HistoryReadFence, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage.history_read_revision(owner)
        })??)
    }

    /// Возвращает текущий снимок строки перед отправкой границы в исходную тему.
    pub(crate) fn history_read_candidate(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        id: Uuid,
    ) -> Result<Option<HistoryMessage>, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage.history_read_candidate(owner, scope, id)
        })??)
    }

    /// Читает подтверждённые сервером строки исходящих UUID в открытой области.
    pub fn confirmed_outgoing(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        ids: &[Uuid],
    ) -> Result<Vec<HistoryMessage>, SyncError> {
        let Ok(author) = owner.user_id.parse::<Uuid>() else {
            return Ok(Vec::new());
        };
        self.auth.with_active_generation(owner, generation, || {
            let mut messages = Vec::new();
            for id in ids {
                if let Some(message) = self.storage.history_read_candidate(owner, scope, *id)?
                    && message.metadata.author_id == Some(author)
                    && !matches!(message.body, MessageBody::KeyService { .. })
                {
                    messages.push(message);
                }
            }
            Ok(messages)
        })?
    }

    /// Применяет только доказанную сервером границу и публикует новую версию флагов.
    pub(crate) fn confirm_history_read(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        boundary: Uuid,
        created_at: &HistoryTime,
        before: HistoryReadFence,
    ) -> Result<bool, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let changed = self
                .storage
                .confirm_history_read(owner, scope, boundary, created_at, before)?;
            if changed {
                self.publish(owner, generation, SyncChange::HistoryReadChanged { scope });
                self.publish(owner, generation, SyncChange::ActivityChanged);
                // Если отдельное событие счётчиков не пришло, каталог и папки сверятся с сервером.
                if let Err(error) = self.storage.request_catalog_and_folder_refresh(owner) {
                    log::warn!(
                        "Не удалось поставить сверку счётчиков прочтения в очередь: {error}"
                    );
                }
            }
            Ok(changed)
        })?
    }

    /// Фиксирует окно и снимок владельца перед сверкой серверных флагов.
    pub(crate) fn prepare_history_read(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        window_scope: HistoryScope,
        window_id: i64,
        scope: Option<HistoryScope>,
    ) -> Result<Option<(HistoryReadGuard, Vec<HistoryMessage>)>, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage
                .prepare_history_read(owner, window_scope, window_id, scope)
        })??)
    }

    /// Публикует только сохранённые флаги той же сессии и окна.
    pub(crate) fn save_history_read(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        guard: HistoryReadGuard,
        messages: &[HistoryReadRow],
    ) -> Result<(), SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            if let Some(scope) = self.storage.save_history_read(owner, guard, messages)? {
                self.publish(owner, generation, SyncChange::HistoryReadChanged { scope });
            }
            Ok(())
        })?
    }

    /// Применяет страницу той же сессии, которая начала запрос, не двигая курсор событий.
    pub fn save_history_page(
        &self,
        request: HistoryRequest,
        messages: &[HistoryMessage],
        edges: HistoryPageEdges,
    ) -> Result<HistoryPageOutcome, SyncError> {
        self.auth
            .with_active_generation(&request.owner, request.generation, || {
                let mut changed = HashSet::new();
                let saved = self.quote_origins.commit_matching(
                    &request.owner,
                    || {
                        self.storage.save_history_page(
                            &request.owner,
                            request.guard,
                            messages,
                            edges,
                        )
                    },
                    |origin, conflicted, saved| {
                        if matches!(saved, HistoryPageOutcome::Saved(_))
                            && messages.iter().any(|message| {
                                if message.id != origin.id {
                                    return false;
                                }
                                let snapshot = QuoteOrigin::from_message(message);
                                // При неопределённом порядке сохранённая история разрешает спор.
                                // Снимок с более ранней правкой известную версию не заменяет.
                                snapshot.compare_time(origin) != Some(Ordering::Less)
                                    && (conflicted || snapshot != *origin)
                            })
                        {
                            changed.insert(origin.id);
                            true
                        } else {
                            false
                        }
                    },
                )?;
                if !changed.is_empty() {
                    self.note_media_change();
                }
                for message_id in changed {
                    self.publish(
                        &request.owner,
                        request.generation,
                        SyncChange::HistoryMessageChanged { message_id },
                    );
                }
                Ok(saved)
            })?
    }

    /// Читает окна активной сессии. Вызывающий модуль заранее подтверждает доступ к области.
    pub fn history_windows(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
    ) -> Result<Vec<HistoryWindow>, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            Ok(self.storage.history_windows(owner, scope)?)
        })?
    }

    /// Перечитывает подтверждённое окно того же входа без запроса к серверу.
    pub fn refresh_history_window(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        id: i64,
    ) -> Result<Option<HistoryWindow>, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            Ok(self
                .storage
                .history_window(owner, scope, id)?
                .filter(|window| !window.needs_refresh))
        })?
    }

    /// Применяет подтверждение реакции для того же размещения и поколения сессии.
    pub(crate) fn confirm_message_reaction(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: crate::messenger::message_actions::MessageTarget,
        emoji: &str,
        selected: bool,
    ) -> Result<(), SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            if self.storage.confirm_message_reaction(
                owner,
                target.message_id,
                target.scope,
                target.topic_id,
                emoji,
                selected,
            )? {
                self.publish(
                    owner,
                    generation,
                    SyncChange::HistoryMessageReactionsChanged {
                        message_id: target.message_id,
                    },
                );
            }
            Ok(())
        })?
    }

    /// Закрепляет активный опрос и доступ к нему перед сетевой командой.
    pub(crate) fn prepare_poll_vote(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        vote: PollVote,
    ) -> Result<Option<PollPlacementFence>, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            Ok(self.storage.prepare_poll_vote(owner, target, vote)?)
        })?
    }

    /// Применяет личный HTTP-снимок в исходном входе и сообщает истории о новом состоянии.
    pub(crate) fn confirm_poll_vote(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        fence: &PollPlacementFence,
        receipt: &HistoryMessage,
    ) -> Result<bool, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let outcome = self
                .storage
                .confirm_poll_vote(owner, target, fence, receipt)?;
            if outcome == Some(true) {
                self.publish(
                    owner,
                    generation,
                    SyncChange::HistoryMessageChanged {
                        message_id: target.message_id,
                    },
                );
            }
            Ok(outcome.is_some())
        })?
    }

    /// Закрепляет состояние доступа перед первым или повторным POST создания опроса.
    pub(crate) fn prepare_poll_creation(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<i64, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            Ok(self.storage.media_history_generation(owner)?)
        })?
    }

    /// Принимает состояние опроса после создания и возвращает общую строку истории.
    pub(crate) fn confirm_poll_creation(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        local_generation: i64,
        receipt: &HistoryMessage,
    ) -> Result<Option<HistoryMessage>, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let Some((message, outcome)) =
                self.storage
                    .confirm_poll_creation(owner, local_generation, receipt)?
            else {
                return Ok(None);
            };
            let update = match outcome {
                PollCreationChange::Inserted => Some(SyncChange::HistoryMessageCreated {
                    scope: HistoryScope {
                        stream_id: message.stream_id,
                        topic_id: Some(message.topic_id),
                    },
                    message_id: message.id,
                }),
                PollCreationChange::Updated => Some(SyncChange::HistoryMessageChanged {
                    message_id: message.id,
                }),
                PollCreationChange::Unchanged => None,
            };
            if let Some(update) = update {
                self.publish(owner, generation, update);
            }
            Ok(Some(message))
        })?
    }

    /// Снимает версию размещения перед запросом от того же владельца и входа.
    pub(crate) fn prepare_message_star(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: crate::messenger::message_actions::MessageTarget,
    ) -> Result<Option<HistoryStarFence>, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            Ok(self.storage.prepare_message_star(owner, target)?)
        })?
    }

    /// Применяет подтверждение флага и сообщает ленте и коллекции отмеченных сообщений.
    pub(crate) fn confirm_message_star(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: crate::messenger::message_actions::MessageTarget,
        starred: bool,
        before: HistoryStarFence,
    ) -> Result<StarConfirmation, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let outcome = self
                .storage
                .confirm_message_star(owner, target, starred, before)?;
            match outcome {
                StarConfirmation::Applied => self.publish(
                    owner,
                    generation,
                    SyncChange::HistoryMessageStarChanged {
                        message_id: target.message_id,
                        starred,
                    },
                ),
                StarConfirmation::Reconcile => {
                    self.star_checks.send_replace(());
                }
                StarConfirmation::Stale => {}
            }
            Ok(outcome)
        })?
    }

    /// Подписывает фоновую задачу на появление несогласованных флагов.
    pub(crate) fn subscribe_star_checks(&self) -> watch::Receiver<()> {
        self.star_checks.subscribe()
    }

    /// Применяет результат сверки только в исходном входе и сообщает о видимой смене флага.
    pub(crate) fn finish_star_check(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        check: &StarCheck,
        starred: Option<bool>,
    ) -> Result<(), SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            if let Some(starred) = self.storage.finish_star_check(owner, check, starred)? {
                self.publish(
                    owner,
                    generation,
                    SyncChange::HistoryMessageStarChanged {
                        message_id: check.target.message_id,
                        starred,
                    },
                );
            }
            Ok(())
        })?
    }

    /// Закрепляет действующую версию строки, которую показал редактор, перед PUT.
    pub(crate) fn prepare_message_edit(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        expected: &HistoryMessage,
    ) -> Result<Option<MessageEditVersion>, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage.prepare_message_edit(owner, expected)
        })??)
    }

    /// Публикует подтверждённую правку точной строки без продвижения курсора журнала.
    pub(crate) fn confirm_message_edit(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        expected: &HistoryMessage,
        version: MessageEditVersion,
        confirmed: &HistoryMessage,
    ) -> Result<bool, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let outcome = self.quote_origins.commit_matching(
                owner,
                || {
                    self.storage
                        .confirm_message_edit(owner, expected, version, confirmed)
                },
                |origin, _, outcome| {
                    *outcome == ConfirmedEdit::Applied && origin.id == confirmed.id
                },
            )?;
            if outcome == ConfirmedEdit::Applied {
                self.note_media_change();
                self.publish(
                    owner,
                    generation,
                    SyncChange::HistoryMessageChanged {
                        message_id: confirmed.id,
                    },
                );
            }
            Ok(outcome != ConfirmedEdit::Stale)
        })?
    }

    /// Сверяет конверт восстановления. Вызывать под блокировкой того же поколения Auth.
    pub(crate) fn matches_key_recovery_source(
        &self,
        owner: &OwnerContext,
        expected: &HistoryMessage,
    ) -> Result<bool, StorageError> {
        self.storage.matches_encrypted_edit(owner, expected)
    }

    /// Находит сохранённые ответы текущего устройства вне открытого окна истории.
    pub fn key_service_responses(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        recipient_device_id: Uuid,
        after: Option<KeyResponseCursor>,
    ) -> Result<KeyResponsePage, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage
                .key_service_responses(owner, recipient_device_id, after)
        })??)
    }

    /// Читает кандидатов для выдачи из сохранённых тем этого стрима и действующего входа.
    /// Право на каждую выдачу проверяет `KeyExchange` по текущим данным сервера.
    pub fn key_service_requests(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
        after: Option<KeyRequestCursor>,
    ) -> Result<KeyRequestPage, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage.key_service_requests(owner, stream_id, after)
        })??)
    }

    /// Принимает ответ отправки только для действующего входа и подходящего снимка.
    pub fn confirm_http_send(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        message: &HistoryMessage,
    ) -> Result<bool, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let confirmed = self.storage.confirm_http_send(owner, message)?;
            if confirmed {
                let scope = HistoryScope {
                    stream_id: message.stream_id,
                    topic_id: Some(message.topic_id),
                };
                self.publish(
                    owner,
                    generation,
                    SyncChange::HistoryMessageCreated {
                        scope,
                        message_id: message.id,
                    },
                );
                self.publish(owner, generation, SyncChange::OutboxChanged { scope });
            }
            Ok(confirmed)
        })?
    }

    /// Читает статус ожидающих сообщений в области истории действующей сессии.
    pub fn outbox(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
    ) -> Result<Vec<OutboxEntry>, SyncError> {
        self.read_outbox(owner, generation, Some(scope))
    }

    /// Читает очередь указанного входа для фоновой обработки или экрана.
    pub(crate) fn read_outbox(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: Option<HistoryScope>,
    ) -> Result<Vec<OutboxEntry>, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            Ok(self.storage.outbox(owner, scope)?)
        })?
    }

    /// Отмечает незавершённые запросы после запуска фоновой задачи.
    pub(crate) fn recover_sends(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            for scope in self.storage.recover_interrupted_sends(owner)? {
                self.publish(owner, generation, SyncChange::OutboxChanged { scope });
            }
            Ok(())
        })?
    }

    /// Разрешает первый POST только после записи захвата в действующей сессии.
    pub(crate) fn claim_send(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        canonical_id: Uuid,
    ) -> Result<Option<PreparedSend>, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let claimed = self.storage.claim_first_send(owner, canonical_id)?;
            if let Some(snapshot) = &claimed {
                self.publish_send(owner, generation, snapshot);
            }
            Ok(claimed)
        })?
    }

    /// Фиксирует итог активной попытки или предварительный отказ для новой записи.
    pub(crate) fn set_send_status(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        snapshot: &PreparedSend,
        claimed: bool,
        status: DeliveryStatus,
    ) -> Result<(), SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            if self
                .storage
                .set_send_status(owner, snapshot.canonical_id, claimed, status)?
            {
                self.publish_send(owner, generation, snapshot);
            }
            Ok(())
        })?
    }

    /// Захватывает ревизию доступа до запроса обычной темы.
    pub fn prepare_draft_opening(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
    ) -> Result<DraftOpening, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage.prepare_draft_opening(owner, stream_id)
        })??)
    }

    /// Читает локальный обычный черновик из известного каталога без разрешения на запись.
    /// Внешний `None` означает отсутствие подходящей темы, внутренний — пустой черновик.
    pub fn read_local_plaintext_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: DraftScope,
        draft_id: Option<uuid::Uuid>,
    ) -> Result<Option<Option<PlaintextDraft>>, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage
                .read_catalog_plaintext_draft(owner, scope, draft_id)
        })??)
    }

    /// Открывает черновик после сетевой проверки точной темы и разрешения обычного текста.
    pub fn open_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        opening: DraftOpening,
        scope: DraftScope,
    ) -> Result<(DraftAccess, Option<PlaintextDraft>), SyncError> {
        self.open_draft_with_id(owner, generation, opening, scope, None)
    }

    /// Читает черновик по UUID после сетевой проверки его точной темы.
    pub fn open_draft_with_id(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        opening: DraftOpening,
        scope: DraftScope,
        draft_id: Option<uuid::Uuid>,
    ) -> Result<(DraftAccess, Option<PlaintextDraft>), SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let access = self.storage.finish_draft_opening(owner, opening, scope)?;
            let draft = self.storage.read_plaintext_draft(&access, draft_id)?;
            Ok((access, draft))
        })?
    }

    /// Пишет ввод в ранее подтверждённую тему, включая временную потерю сети.
    pub fn save_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        access: &DraftAccess,
        draft: &PlaintextDraft,
    ) -> Result<DraftWriteOutcome, SyncError> {
        if has_protected_draft(&draft.markdown)
            || draft.replies.as_ref().is_some_and(|replies| {
                replies.tabs.iter().any(|tab| {
                    has_protected_draft(&tab.answer)
                        || tab.fragment.as_deref().is_some_and(has_protected_draft)
                })
            })
        {
            return Err(StorageError::InvalidDraftRecord.into());
        }
        self.save_draft_text(owner, generation, access, draft)
    }

    /// Сохраняет буквальные маркеры только для отдельно подтверждённого внешнего Markdown.
    pub fn save_external_draft(
        &self,
        target: &PlainSendTarget,
        access: &DraftAccess,
        draft: &PlaintextDraft,
    ) -> Result<DraftWriteOutcome, SyncError> {
        let (owner, generation, scope) = target.address();
        if !target.literal_markers_allowed() || access.scope() != scope {
            return Err(StorageError::StaleDraftAccess.into());
        }
        self.save_draft_text(owner, generation, access, draft)
    }

    /// Записывает уже классифицированный текст в область действующего входа.
    fn save_draft_text(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        access: &DraftAccess,
        draft: &PlaintextDraft,
    ) -> Result<DraftWriteOutcome, SyncError> {
        if !access.belongs_to(owner) {
            return Err(StorageError::StaleDraftAccess.into());
        }
        Ok(self
            .auth
            .with_confirmed_generation(owner, generation, || {
                self.storage.save_plaintext_draft(access, draft)
            })??)
    }

    /// Отзывает обычную запись версии, посылая в хранилище только её адрес.
    pub fn protect_draft(
        &self,
        target: &PlainSendTarget,
        access: &DraftAccess,
        version: DraftVersion,
    ) -> Result<bool, SyncError> {
        let (owner, generation, scope) = target.address();
        if !target.fragments_allowed() || !access.belongs_to(owner) || access.scope() != scope {
            return Err(StorageError::StaleDraftAccess.into());
        }
        let recorded = self
            .auth
            .with_confirmed_generation(owner, generation, || {
                self.storage.protect_plaintext_draft(access, version)
            })??;
        if recorded {
            let _ = self.updates.send(SyncUpdate {
                context: owner.clone(),
                generation,
                change: SyncChange::DraftPurgePending,
            });
        }
        Ok(recorded)
    }

    /// Создаёт снимок отправки и возвращает его только после записи для действующего входа.
    pub fn prepare_send(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: uuid::Uuid,
        topic_id: uuid::Uuid,
        markdown: String,
    ) -> Result<PreparedSend, PrepareSendError> {
        self.prepare_send_with_draft(owner, generation, stream_id, topic_id, markdown, None)
    }

    /// Готовит очередь вместе с передачей ответственности за конкретную версию черновика.
    pub fn prepare_send_with_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
        topic_id: Uuid,
        markdown: String,
        draft: Option<(&DraftAccess, DraftVersion)>,
    ) -> Result<PreparedSend, PrepareSendError> {
        if markdown.trim().is_empty() || markdown.chars().count() > MAX_MESSAGE_CHARACTERS {
            return Err(PrepareSendError::InvalidText);
        }
        self.prepare_send_body(
            owner,
            generation,
            stream_id,
            topic_id,
            PreparedSendBody::Markdown(markdown),
            draft,
        )
    }

    /// Фиксирует уже подготовленное содержимое и выдаёт устойчивые UUID отправки.
    pub(crate) fn prepare_send_body(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
        topic_id: Uuid,
        body: PreparedSendBody,
        draft: Option<(&DraftAccess, DraftVersion)>,
    ) -> Result<PreparedSend, PrepareSendError> {
        if matches!(&body, PreparedSendBody::Markdown(text) if has_protected_draft(text)) {
            return Err(PrepareSendError::InvalidText);
        }
        self.save_prepared_body(
            owner,
            generation,
            DraftScope {
                stream_id,
                topic_id,
            },
            body,
            draft,
            None,
        )
    }

    /// Принимает Markdown внешнего провайдера с буквальными маркерами в подтверждённой теме.
    pub fn prepare_external_send(
        &self,
        target: &PlainSendTarget,
        markdown: String,
        draft: Option<(&DraftAccess, DraftVersion)>,
    ) -> Result<PreparedSend, PrepareSendError> {
        if !target.literal_markers_allowed()
            || markdown.trim().is_empty()
            || markdown.chars().count() > MAX_MESSAGE_CHARACTERS
        {
            return Err(PrepareSendError::InvalidText);
        }
        let (owner, generation, scope) = target.address();
        self.save_prepared_body(
            owner,
            generation,
            scope,
            PreparedSendBody::Markdown(markdown),
            draft,
            None,
        )
    }

    /// Восстанавливает обычный текст для подтверждённой темы. Сложные черновики остаются в базе.
    pub fn read_current_text_draft(
        &self,
        target: &CurrentPlainSendTarget,
    ) -> Result<Option<PlaintextDraft>, SyncError> {
        let (target, access) = target.parts();
        let (owner, generation, _) = target.address();
        let draft = self.auth.with_active_generation(owner, generation, || {
            self.storage.read_composer_draft(access, None, true)
        })??;
        Ok(draft.map(|(draft, _)| draft))
    }

    /// Восстанавливает обычный текст из каталога, когда отправка недоступна.
    pub fn read_cached_text_draft(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        history: HistoryScope,
    ) -> Result<Option<PlaintextDraft>, SyncError> {
        let draft = self
            .auth
            .with_confirmed_generation(owner, generation, || {
                self.storage
                    .read_catalog_composer_draft(owner, history, None, true)
            })??;
        Ok(draft.flatten().map(|(draft, _)| draft))
    }

    /// Повышает локальную версию текста или начинает отдельный черновик.
    pub fn save_current_text_draft(
        &self,
        target: &CurrentPlainSendTarget,
        previous: Option<DraftVersion>,
        markdown: String,
    ) -> Result<DraftVersion, SyncError> {
        self.save_current_composer_draft(target, previous, markdown, None)
    }

    /// Сохраняет обычный ввод или один ответ на целое сообщение в том же формате, что Desktop.
    pub fn save_current_composer_draft(
        &self,
        target: &CurrentPlainSendTarget,
        previous: Option<DraftVersion>,
        markdown: String,
        source: Option<Uuid>,
    ) -> Result<DraftVersion, SyncError> {
        let replies = source.map(|message_id| {
            let active = Uuid::new_v4();
            DraftReplies {
                active,
                tabs: vec![DraftReply {
                    id: active,
                    message_id,
                    fragment: None,
                    answer: markdown.clone(),
                    creation: 0,
                }],
            }
        });
        self.save_current_reply_draft(target, previous, markdown, replies)
    }

    /// Сохраняет вкладки обычных цитат с их стабильными идентификаторами.
    pub fn save_current_reply_draft(
        &self,
        target: &CurrentPlainSendTarget,
        previous: Option<DraftVersion>,
        markdown: String,
        replies: Option<DraftReplies>,
    ) -> Result<DraftVersion, SyncError> {
        let (target, access) = target.parts();
        let (owner, generation, _) = target.address();
        if !target.literal_markers_allowed() && has_protected_draft(&markdown) {
            return Err(StorageError::InvalidDraftRecord.into());
        }
        if replies.as_ref().is_some_and(|replies| {
            target.literal_markers_allowed()
                || replies.tabs.is_empty()
                || !replies.tabs.iter().any(|tab| tab.id == replies.active)
                || replies
                    .tabs
                    .iter()
                    .map(|tab| tab.id)
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != replies.tabs.len()
                || replies.tabs.iter().any(|tab| {
                    tab.id.is_nil()
                        || tab.message_id.is_nil()
                        || tab
                            .fragment
                            .as_ref()
                            .is_some_and(|text| text.trim().is_empty())
                        || has_protected_draft(&tab.answer)
                })
        }) {
            return Err(StorageError::InvalidDraftRecord.into());
        }
        let snapshot = |id, version| {
            let replies = replies.clone();
            PlaintextDraft {
                id,
                version,
                markdown: if replies.is_some() {
                    String::new()
                } else {
                    markdown.clone()
                },
                replies,
            }
        };
        self.auth.with_confirmed_generation(owner, generation, || {
            // При смене темы или конфликте версии сохраняем введённый текст отдельно.
            // Чужая правка остаётся в исходной записи.
            if let Some(previous) = previous
                && let Some((current, composer_text)) =
                    self.storage
                        .read_composer_draft(access, Some(previous.id), false)?
                && current.version == previous.version
                && is_mobile_draft(&current, composer_text)
                && let Some(version) = previous
                    .version
                    .checked_add(1)
                    .filter(|version| i64::try_from(*version).is_ok())
            {
                let draft = snapshot(previous.id, version);
                if matches!(
                    self.storage
                        .save_plaintext_draft_with_origin(access, &draft, true)?,
                    DraftWriteOutcome::Saved | DraftWriteOutcome::Unchanged
                ) {
                    return Ok(DraftVersion {
                        id: draft.id,
                        version,
                    });
                }
            }

            let draft = snapshot(Uuid::new_v4(), 1);
            match self
                .storage
                .save_plaintext_draft_with_origin(access, &draft, true)?
            {
                DraftWriteOutcome::Saved | DraftWriteOutcome::Unchanged => Ok(DraftVersion {
                    id: draft.id,
                    version: draft.version,
                }),
                _ => Err(StorageError::InvalidDraftVersion.into()),
            }
        })?
    }

    /// Готовит проверенный открытый текст, пока точная тема сохраняет выданный доступ.
    pub fn prepare_current_plain_send(
        &self,
        target: &CurrentPlainSendTarget,
        markdown: String,
    ) -> Result<PreparedSend, PrepareSendError> {
        self.prepare_current_plain_send_with_draft(target, markdown, None)
    }

    /// Передаёт очереди именно ту версию текста, которую приняло нажатие «Отправить».
    pub fn prepare_current_plain_send_with_draft(
        &self,
        target: &CurrentPlainSendTarget,
        markdown: String,
        draft: Option<(DraftVersion, &str)>,
    ) -> Result<PreparedSend, PrepareSendError> {
        let (target, access) = target.parts();
        if markdown.trim().is_empty()
            || markdown.chars().count() > MAX_MESSAGE_CHARACTERS
            || (has_protected_draft(&markdown) && !target.literal_markers_allowed())
        {
            return Err(PrepareSendError::InvalidText);
        }
        let (owner, generation, scope) = target.address();
        self.save_prepared_body(
            owner,
            generation,
            scope,
            PreparedSendBody::Markdown(markdown),
            draft.map(|(version, _)| (access, version)),
            Some(SendPermit::Plain(
                access,
                ComposerDraftMatch {
                    replies: None,
                    text: draft.map_or("", |(_, text)| text),
                    source: None,
                },
            )),
        )
    }

    /// Формирует ссылку на подтверждённый оригинал и ставит ответ в очередь обычной темы.
    pub fn prepare_current_plain_reply(
        &self,
        target: &CurrentPlainSendTarget,
        answer: String,
        draft: Option<DraftVersion>,
        source: &crate::messenger::quote::PlainReplySource,
        author: &str,
    ) -> Result<PreparedSend, PrepareSendError> {
        let (target, access) = target.parts();
        let (owner, generation, scope) = target.address();
        let original = &source.original;
        if source.fragment.is_some()
            || original.stream_id != scope.stream_id
            || original.topic_id != scope.topic_id
            || !source.belongs_to(owner, generation)
        {
            return Err(PrepareSendError::SourceChanged);
        }
        let reference = crate::messenger::quote::reference(original.id, author, None);
        let markdown = format!("{reference}\n\n{answer}");
        if target.literal_markers_allowed()
            || answer.trim().is_empty()
            || markdown.chars().count() > MAX_MESSAGE_CHARACTERS
            || has_protected_draft(&answer)
        {
            return Err(PrepareSendError::InvalidText);
        }
        self.save_prepared_body(
            owner,
            generation,
            scope,
            PreparedSendBody::Markdown(markdown),
            draft.map(|version| (access, version)),
            Some(SendPermit::Reply(
                access,
                ComposerDraftMatch {
                    replies: None,
                    text: &answer,
                    source: Some(original.id),
                },
                source,
            )),
        )
    }

    /// Готовит ответ с несколькими проверенными цитатами в одной точной теме.
    pub fn prepare_current_quoted_reply(
        &self,
        target: &CurrentPlainSendTarget,
        answer: String,
        sources: &[crate::messenger::quote::PlainReplySource],
        authors: &[String],
        draft: Option<(DraftVersion, &DraftReplies)>,
    ) -> Result<PreparedSend, PrepareSendError> {
        let (target, access) = target.parts();
        let (owner, generation, scope) = target.address();
        if sources.is_empty()
            || sources.len() != authors.len()
            || sources.iter().any(|source| {
                !source.belongs_to(owner, generation)
                    || source.original.stream_id != scope.stream_id
                    || source.original.topic_id != scope.topic_id
            })
        {
            return Err(PrepareSendError::SourceChanged);
        }
        if let Some((_, replies)) = draft
            && (answer
                != replies
                    .tabs
                    .iter()
                    .map(|tab| tab.answer.as_str())
                    .filter(|text| !text.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n")
                || replies
                    .tabs
                    .iter()
                    .map(|tab| tab.id)
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != replies.tabs.len()
                || replies.tabs.len() != sources.len()
                || replies.tabs.iter().zip(sources).any(|(tab, source)| {
                    tab.message_id != source.original.id || tab.fragment != source.fragment
                }))
        {
            return Err(PrepareSendError::SourceChanged);
        }
        // Незакрытая ограда поглотит ссылки следующих вкладок. Оставляем черновик для правки.
        if draft.is_some_and(|(_, replies)| {
            replies
                .tabs
                .iter()
                .take(replies.tabs.len().saturating_sub(1))
                .any(|tab| crate::messenger::quote::has_open_code_fence(tab.answer.trim()))
        }) {
            return Err(PrepareSendError::OpenQuoteCodeFence);
        }
        let mut blocks: Vec<String> = sources
            .iter()
            .zip(authors)
            .enumerate()
            .map(|(index, (source, author))| {
                let mut block = crate::messenger::quote::reference(
                    source.original.id,
                    author,
                    source.fragment.as_deref(),
                );
                if let Some((_, replies)) = draft {
                    let text = replies.tabs[index].answer.trim();
                    if !text.is_empty() {
                        block.push_str("\n\n");
                        block.push_str(text);
                    }
                }
                block
            })
            .collect();
        if draft.is_none() {
            blocks.push(answer.clone());
        }
        let markdown = blocks.join("\n\n");
        if target.literal_markers_allowed()
            || answer.trim().is_empty()
            || markdown.chars().count() > MAX_MESSAGE_CHARACTERS
            || has_protected_draft(&answer)
        {
            return Err(PrepareSendError::InvalidText);
        }
        self.save_prepared_body(
            owner,
            generation,
            scope,
            PreparedSendBody::Markdown(markdown),
            draft.map(|(version, _)| (access, version)),
            Some(SendPermit::Replies(
                access,
                draft.map(|(_, replies)| replies),
                sources,
            )),
        )
    }

    /// Сохраняет одну пересылку, пока каждый оригинал и тема назначения доступны.
    pub(crate) fn prepare_forward(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: DraftScope,
        markdown: String,
        permit: ForwardPermit<'_>,
    ) -> Result<PreparedSend, PrepareSendError> {
        self.save_prepared_body(
            owner,
            generation,
            scope,
            PreparedSendBody::Markdown(markdown),
            None,
            Some(SendPermit::Forward(permit)),
        )
    }

    /// Фиксирует уже проверенное тело и точный адрес очереди.
    fn save_prepared_body(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: DraftScope,
        body: PreparedSendBody,
        draft: Option<(&DraftAccess, DraftVersion)>,
        permit: Option<SendPermit<'_>>,
    ) -> Result<PreparedSend, PrepareSendError> {
        let DraftScope {
            stream_id,
            topic_id,
        } = scope;
        self.auth
            .with_active_generation(owner, generation, || {
                let save = |plain: Option<(&DraftAccess, ComposerDraftMatch<'_>)>| {
                    let canonical_id = uuid::Uuid::new_v4();
                    let message = PreparedSend {
                        canonical_id,
                        public_id: public_send_id(topic_id, canonical_id),
                        stream_id,
                        topic_id,
                        body,
                    };
                    if !self
                        .storage
                        .save_prepared_send_with_access(owner, &message, draft, plain)
                        .map_err(SyncError::from)?
                    {
                        return Err(PrepareSendError::IdCollision);
                    }
                    self.publish_send(owner, generation, &message);
                    Ok(message)
                };
                match permit {
                    Some(SendPermit::Plain(access, expected)) => save(Some((access, expected))),
                    Some(SendPermit::Reply(access, expected, source)) => {
                        if !source
                            .fence
                            .still_matches(&self.storage, owner, &source.original)?
                        {
                            return Err(PrepareSendError::SourceChanged);
                        }
                        save(Some((access, expected)))
                    }
                    Some(SendPermit::Replies(access, replies, sources)) => {
                        for source in sources {
                            if !source.fence.still_matches(
                                &self.storage,
                                owner,
                                &source.original,
                            )? {
                                return Err(PrepareSendError::SourceChanged);
                            }
                        }
                        if let Some(replies) = replies {
                            save(Some((
                                access,
                                ComposerDraftMatch {
                                    text: "",
                                    source: None,
                                    replies: Some(replies),
                                },
                            )))
                        } else {
                            save(None)
                        }
                    }
                    Some(SendPermit::Forward(permit)) => permit
                        .streams
                        .with_current(|| {
                            // Auth держит блокировку владельца до сохранения. События истории
                            // и отзыв доступа используют ту же блокировку.
                            let destination = HistoryScope {
                                stream_id,
                                topic_id: Some(topic_id),
                            };
                            if self
                                .storage
                                .media_access_revision(owner, destination)
                                .map_err(SyncError::from)?
                                != permit.destination_revision
                            {
                                return Err(PrepareSendError::SourceChanged);
                            }
                            for (original, fence) in permit.originals {
                                if !fence.still_matches(&self.storage, owner, original)? {
                                    return Err(PrepareSendError::SourceChanged);
                                }
                            }
                            save(None)
                        })
                        .ok_or(PrepareSendError::SourceChanged)?,
                    None => save(None),
                }
            })
            .map_err(SyncError::from)?
    }

    /// Повторяет защищённую отправку с тем же конвертом и адресом после явного действия.
    pub fn retry_encrypted_send(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        canonical_id: Uuid,
    ) -> Result<bool, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            let snapshot = self.storage.retry_encrypted_send(owner, canonical_id)?;
            if let Some(snapshot) = &snapshot {
                self.publish_send(owner, generation, snapshot);
            }
            Ok(snapshot.is_some())
        })?
    }

    /// Подписывает оболочку на изменения. После пропуска событий счётчик можно перечитать.
    pub fn subscribe(&self) -> broadcast::Receiver<SyncUpdate> {
        self.updates.subscribe()
    }

    /// Сверяет подтверждённые флаги всех сообщений одной группы в действующей сессии.
    pub fn notification_messages_read(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        message_ids: &[Uuid],
    ) -> Result<bool, SyncError> {
        Ok(self.auth.with_active_generation(owner, generation, || {
            self.storage
                .notification_messages_read(owner, scope, message_ids)
        })??)
    }

    /// Применяет точные серверные флаги, пока владелец и версия истории актуальны.
    pub(crate) fn save_notification_read(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        before: HistoryReadFence,
        messages: &[HistoryReadRow],
    ) -> Result<(), SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            if self
                .storage
                .save_notification_read(owner, scope, before, messages)?
            {
                self.publish(owner, generation, SyncChange::HistoryReadChanged { scope });
            }
            Ok(())
        })?
    }

    /// Проверяет цель клика в действующей сессии и возвращает подтверждённый адрес сообщения.
    pub fn resolve_notification_target(
        &self,
        target: NotificationTarget,
        generation: SessionGeneration,
    ) -> Result<NotificationTarget, NotificationTargetError> {
        let exists = self
            .auth
            .with_active_generation(&target.context, generation, || {
                self.storage.contains_notification_target(&target)
            })??;
        if exists {
            Ok(target)
        } else {
            Err(NotificationTargetError::UnknownTarget)
        }
    }

    /// Записывает событие, пока поколение сессии остаётся действующим.
    /// Проверка сессии и запись защищены одной блокировкой аккаунта.
    pub fn apply(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        source: &str,
        event: Event,
    ) -> Result<ApplyOutcome, SyncError> {
        self.auth.with_active_generation(owner, generation, || {
            if matches!(event, Event::SourceReady(_)) {
                if source == crate::messenger::SOURCE_ID {
                    self.publish(owner, generation, SyncChange::MessengerSourceReady);
                }
                return Ok(ApplyOutcome::Applied);
            }
            if let Event::UnreadBaseline { cursor, count } = &event {
                if self.storage.apply_unread_baseline(owner, cursor, *count)? {
                    self.publish(owner, generation, SyncChange::Unread(*count));
                }
                if source == crate::messenger::SOURCE_ID {
                    self.publish(owner, generation, SyncChange::MessengerSourceReady);
                }
                return Ok(ApplyOutcome::Applied);
            }

            let unread = match &event {
                Event::UnreadChanged { count, .. } => Some(*count),
                _ => None,
            };
            let notification_scope = match &event {
                Event::IncomingMessage { scope, message, .. }
                    if message.body.markdown().is_some() =>
                {
                    Some(*scope)
                }
                _ => None,
            };
            let placement = match &event {
                Event::MessageCreated { placement, .. }
                | Event::IncomingMessage { placement, .. } => placement.as_ref(),
                _ => None,
            };
            let metadata = match &event {
                Event::MessageCreated { metadata, .. }
                | Event::IncomingMessage { metadata, .. } => metadata.as_ref(),
                _ => None,
            };
            let created_read = match &event {
                Event::MessageCreated { read, .. } | Event::IncomingMessage { read, .. } => *read,
                _ => None,
            };
            let read_marks = match &event {
                Event::HistoryRead { flags, scope, .. } => Some(EventReadMarks {
                    flags,
                    scope: *scope,
                }),
                _ => None,
            };
            let history = match &event {
                Event::HistoryChanged { change, .. } => Some(change),
                _ => None,
            };
            let own_reaction = match &event {
                Event::OwnMessageReactionChanged {
                    message_id,
                    emoji,
                    selected,
                    ..
                } => Some((*message_id, emoji.as_str(), *selected)),
                _ => None,
            };
            let folder = match &event {
                Event::FolderChanged { change, .. } => Some(*change),
                Event::CatalogCountsChanged { folder, .. } => *folder,
                Event::UnreadChanged { .. } => Some(FolderChange::Refresh(Some(Uuid::nil()))),
                _ => None,
            };
            let catalog_counts = match &event {
                Event::CatalogCountsChanged { counts, .. } => Some(counts),
                _ => None,
            };
            let avatar = match (&event, source) {
                (
                    Event::UserUpdated {
                        user_id, avatar, ..
                    },
                    crate::messenger::SOURCE_ID,
                ) => Some(match avatar {
                    AvatarUpdate::Reference(reference) => AvatarEvent::Snapshot {
                        user_id: *user_id,
                        reference: reference.as_deref(),
                    },
                    AvatarUpdate::Reconcile => AvatarEvent::Reconcile { user_id: *user_id },
                }),
                (Event::FileDeleted { file_id, .. }, crate::messenger::SOURCE_ID) => {
                    Some(AvatarEvent::FileDeleted { file_id: *file_id })
                }
                _ => None,
            };
            let media_invalidated = match (&event, source) {
                (
                    Event::FileDeleted { file_id, .. } | Event::FileUpdated { file_id, .. },
                    crate::messenger::SOURCE_ID,
                ) => Some(*file_id),
                _ => None,
            };
            let write = || {
                self.storage.apply(
                    owner,
                    source,
                    event.cursor(),
                    EventWrite {
                        message: event.message(),
                        unread,
                        notification_scope,
                        placement,
                        metadata,
                        history,
                        created_read,
                        read_marks,
                        own_reaction,
                        folder,
                        catalog_counts,
                        avatar,
                        media_invalidated,
                        checkpoint: matches!(event, Event::Checkpoint(_)),
                    },
                )
            };
            let revocation = match history {
                Some(HistoryChange::RemoveStream(id)) if source == crate::messenger::SOURCE_ID => {
                    id.parse().ok()
                }
                _ => None,
            };
            let saved = if let Some(file_id) = media_invalidated {
                self.protected_files
                    .commit_matching(owner, write, |candidate, saved| {
                        *candidate == file_id && saved.outcome == ApplyOutcome::Applied
                    })?
            } else if let Some(change) = history.filter(|_| source == crate::messenger::SOURCE_ID) {
                self.quote_origins.commit_matching(
                    owner,
                    || {
                        if let Some(stream) = revocation {
                            self.fragment_origins
                                .commit(owner, Some(stream), write, |saved| saved.history_changed)
                        } else {
                            write()
                        }
                    },
                    |origin, _, saved| saved.history_changed && origin.affected_by(change),
                )?
            } else {
                write()?
            };
            if saved.outcome == ApplyOutcome::Applied
                && source == crate::messenger::SOURCE_ID
                && (saved.history_changed || media_invalidated.is_some())
            {
                self.note_media_change();
                if let Some(file_id) = media_invalidated {
                    self.publish(
                        owner,
                        generation,
                        SyncChange::MediaFileInvalidated { file_id },
                    );
                }
            }
            if let Some(count) = unread.filter(|_| saved.unread_changed) {
                self.publish(owner, generation, SyncChange::Unread(count));
            }
            if let (Some(placement), Some(_), Some(message)) =
                (placement, metadata, event.message())
                && let (Ok(stream_id), Ok(topic_id), Ok(message_id)) = (
                    placement.stream_id.parse(),
                    placement.topic_id.parse(),
                    message.id.parse(),
                )
            {
                let scope = HistoryScope {
                    stream_id,
                    topic_id: Some(topic_id),
                };
                if saved.message_inserted {
                    self.publish(
                        owner,
                        generation,
                        SyncChange::HistoryMessageCreated { scope, message_id },
                    );
                } else if saved.created_poll_updated {
                    self.publish(
                        owner,
                        generation,
                        SyncChange::HistoryMessageChanged { message_id },
                    );
                }
                // REST может записать эту строку первым. Допуск рабочего процесса зависит от
                // нового курсора WS, а не от результата INSERT для общего тела истории.
                if saved.outcome == ApplyOutcome::Applied
                    && source == crate::messenger::SOURCE_ID
                    && let Some(change) = key_service_update(scope, message_id, &message.body)
                {
                    self.publish(owner, generation, change);
                }
                if saved.send_confirmed {
                    self.publish(owner, generation, SyncChange::OutboxChanged { scope });
                }
            }
            if saved.outcome == ApplyOutcome::Applied && source == crate::messenger::SOURCE_ID {
                if let Event::MailChanged { change, .. } = &event {
                    self.publish(owner, generation, SyncChange::MailChanged(*change));
                }
                if let Some((message_id, starred, outcome)) = saved.star_update {
                    if matches!(outcome, StarEvent::Check { .. }) {
                        self.star_checks.send_replace(());
                    }
                    let change = match outcome {
                        StarEvent::Publish => Some(SyncChange::HistoryMessageStarChanged {
                            message_id,
                            starred,
                        }),
                        StarEvent::Refresh | StarEvent::Check { refresh: true } => {
                            Some(SyncChange::StarredActivityChanged)
                        }
                        StarEvent::Unchanged | StarEvent::Check { refresh: false } => None,
                    };
                    if let Some(change) = change {
                        self.publish(owner, generation, change);
                    }
                }
                if let Some(message_id) = saved.reaction_message {
                    self.publish(
                        owner,
                        generation,
                        SyncChange::HistoryMessageReactionsChanged { message_id },
                    );
                }
                if matches!(
                    event,
                    Event::HistoryRead { .. } | Event::CatalogCountsChanged { .. }
                ) {
                    self.publish(owner, generation, SyncChange::ActivityChanged);
                }
                for scope in saved.read_scopes {
                    self.publish(owner, generation, SyncChange::HistoryReadChanged { scope });
                }
                let revalidate = match &event {
                    Event::HistoryRead {
                        revalidate: true,
                        scope,
                        ..
                    } => Some(*scope),
                    Event::CatalogCountsChanged {
                        revalidate_read: true,
                        counts,
                        ..
                    } => Some(Some(HistoryScope {
                        stream_id: counts.stream_id,
                        topic_id: counts.topic_id,
                    })),
                    _ => saved.count_read_scope.map(Some),
                };
                if let Some(scope) = revalidate {
                    self.publish(
                        owner,
                        generation,
                        SyncChange::HistoryReadRevalidate { scope },
                    );
                }
                for &user_id in &saved.avatar_changed {
                    self.publish_avatar_change(owner, generation, user_id);
                }
                let sidebar = match &event {
                    Event::SidebarChanged { change, .. } => Some(change),
                    Event::FolderChanged { sidebar, .. }
                    | Event::UserUpdated { sidebar, .. }
                    | Event::CatalogCountsChanged { sidebar, .. } => sidebar.as_deref(),
                    _ => None,
                };
                if let Some(change) = sidebar {
                    for stream_id in self.sidebar_cache.apply(owner, generation, change) {
                        self.publish(
                            owner,
                            generation,
                            SyncChange::SidebarDetailsChanged { stream_id },
                        );
                    }
                }
                if saved.history_changed
                    && let Some(change) = history.and_then(history_update)
                {
                    match &change {
                        SyncChange::HistoryAccessRevoked(HistoryRevocation::Stream(id)) => {
                            self.sidebar_cache
                                .invalidate(owner, generation, Some(*id), true);
                        }
                        SyncChange::HistoryAccessRevoked(HistoryRevocation::Topic {
                            stream_id,
                            topic_id,
                        }) => {
                            for stream_id in self.sidebar_cache.apply(
                                owner,
                                generation,
                                &SidebarChange::RemoveTopic {
                                    stream_id: *stream_id,
                                    topic_id: *topic_id,
                                },
                            ) {
                                self.publish(
                                    owner,
                                    generation,
                                    SyncChange::SidebarDetailsChanged { stream_id },
                                );
                            }
                        }
                        _ => {}
                    }
                    self.publish(owner, generation, change);
                }
            }
            if saved.message_inserted
                && let Event::IncomingMessage {
                    message,
                    scope,
                    metadata,
                    ..
                } = event
                && message.body.markdown().is_some()
            {
                self.publish(
                    owner,
                    generation,
                    SyncChange::IncomingMessage {
                        scope,
                        message_id: message.id,
                        created_at: metadata.map(|row| row.created_at),
                    },
                );
            }
            Ok(saved.outcome)
        })?
    }

    /// Сообщает, что очередь указанной темы изменилась.
    fn publish_send(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        snapshot: &PreparedSend,
    ) {
        self.publish(
            owner,
            generation,
            SyncChange::OutboxChanged {
                scope: HistoryScope {
                    stream_id: snapshot.stream_id,
                    topic_id: Some(snapshot.topic_id),
                },
            },
        );
    }

    /// Освобождает снимки и закрывает подписку на список после завершения сессии.
    pub(crate) fn clear_messenger_session(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) {
        self.sidebar_cache.clear_session(owner, generation);
        self.avatar_cache.clear_session(owner, generation);
    }

    /// Перечитывает панель после подтверждённого действия текущего пользователя.
    pub(crate) fn refresh_sidebar(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
    ) -> Result<(), AuthError> {
        self.auth.with_active_generation(owner, generation, || {
            self.sidebar_cache
                .invalidate(owner, generation, Some(stream_id), false);
            self.publish(
                owner,
                generation,
                SyncChange::SidebarDetailsChanged { stream_id },
            );
        })
    }

    /// Перечитывает сведения и ставит обновление каталога в очередь после команды.
    pub(crate) fn refresh_sidebar_catalog(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
    ) -> Result<(), AuthError> {
        self.refresh_sidebar(owner, generation, stream_id)?;
        self.auth.with_active_generation(owner, generation, || {
            if let Err(error) = self.storage.request_catalog_refresh(owner) {
                // Сервер уже применил действие. Сбой сверки не меняет его результат.
                log::warn!("Не удалось запросить обновление каталога разговоров: {error}");
            }
        })
    }

    /// Скрывает историю сразу после выхода. Запись в базу обновит событие `stream.deleted`.
    pub(crate) fn complete_sidebar_leave(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
        leave_grant: u64,
    ) -> Result<(), AuthError> {
        self.auth.with_active_generation(owner, generation, || {
            if self
                .sidebar_cache
                .complete_leave(owner, generation, stream_id, leave_grant)
            {
                self.publish(
                    owner,
                    generation,
                    SyncChange::HistoryAccessRevoked(HistoryRevocation::Stream(stream_id)),
                );
            }
        })
    }

    /// Сообщает подписчикам аватара об изменении после записи в базу в действующей сессии.
    pub(crate) fn publish_avatar_change(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        user_id: Uuid,
    ) {
        self.publish(owner, generation, SyncChange::AvatarChanged { user_id });
    }

    /// Публикует изменение под блокировкой действующей сессии после записи в базу.
    fn publish(&self, owner: &OwnerContext, generation: SessionGeneration, change: SyncChange) {
        let _ = self.updates.send(SyncUpdate {
            context: owner.clone(),
            generation,
            change,
        });
    }
}

/// Даёт рабочему процессу только адрес ответа. Перед применением он заново читает серверные записи.
fn key_service_update(
    scope: HistoryScope,
    message_id: Uuid,
    body: &MessageBody,
) -> Option<SyncChange> {
    let MessageBody::KeyService { payload, .. } = body else {
        return None;
    };
    let target = match payload {
        KeyServicePayload::Grant { target, .. } | KeyServicePayload::Reject(target) => target,
        _ => return None,
    };
    Some(SyncChange::KeyServiceMessage {
        scope,
        message_id,
        key_id: target.key_uuid,
        recipient_device_id: target.recipient_device_id.clone(),
    })
}

/// Выбирает изменение, которое открытая история должна показать после записи.
fn history_update(change: &HistoryChange) -> Option<SyncChange> {
    let update = match change {
        HistoryChange::Edit { message, .. } => SyncChange::HistoryMessageChanged {
            message_id: message.id.parse().ok()?,
        },
        HistoryChange::RemoveMessage(id) => SyncChange::HistoryMessageChanged {
            message_id: id.parse().ok()?,
        },
        HistoryChange::RemoveStream(id) => {
            SyncChange::HistoryAccessRevoked(HistoryRevocation::Stream(id.parse().ok()?))
        }
        HistoryChange::RemoveTopic(address) => {
            SyncChange::HistoryAccessRevoked(HistoryRevocation::Topic {
                stream_id: address.stream_id.parse().ok()?,
                topic_id: address.topic_id.parse().ok()?,
            })
        }
    };
    Some(update)
}
