//! Хранит аватары, папки, сообщения, счётчики, позиции чтения, черновики и очередь отправки в SQLite.
//! Сначала описаны данные и таблицы, затем чтение и запись.

mod avatars;
mod catalog_counts;
mod catalog_messages;
mod drafts;
mod folders;
mod history;
mod key_lifecycle;
mod key_messages;
pub mod media;
mod outbox;
mod quick_reactions;

pub(crate) use avatars::{AvatarEvent, AvatarFence, AvatarSnapshot};
pub(crate) use catalog_messages::{CatalogMessage, CatalogSnapshot};
pub use drafts::single_whole_reply;
pub(crate) use drafts::{ComposerDraftMatch, is_mobile_draft};
pub use drafts::{
    DraftAccess, DraftListEntry, DraftOpening, DraftReplies, DraftReply, DraftScope, DraftVersion,
    DraftWriteOutcome, PlaintextDraft,
};
pub use folders::FolderChange;
pub(crate) use history::{
    ConfirmedEdit, HistoryPageGuard, HistoryReadFence, HistoryReadGuard, HistoryReadRow,
    HistoryStarFence, MessageEditVersion, PollCreationChange, PollPlacementFence, StarCheck,
    StarConfirmation, StarEvent,
};
pub use history::{
    HistoryDirection, HistoryEdge, HistoryMessage, HistoryMetadata, HistoryPageEdges,
    HistoryPageOutcome, HistoryPageTarget, HistoryScope, HistoryTime, HistoryWindow,
    MessageReaction,
};
pub(crate) use key_lifecycle::{LifecyclePhase, StoredKeyLifecycle};
pub use key_messages::{
    KeyRequestCursor, KeyRequestHint, KeyRequestPage, KeyResponseCursor, KeyResponseHint,
    KeyResponsePage, KeyResponseTarget, KeyServicePayload,
};

pub use outbox::{DeliveryStatus, OutboxEntry, PreparedSend, PreparedSendBody, SendBlock};

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    context::OwnerContext,
    messenger::catalog::{CatalogCounts, Chat},
    notification_target::NotificationTarget,
};

/// Позиция в журнале событий, с которой можно продолжить чтение.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cursor {
    pub epoch_generation: String, // Метка журнала от источника. Позиции сравнимы только при одинаковой метке.
    pub epoch_version: u64,       // Номер события внутри этого журнала.
}

/// Содержимое одного сообщения в журнале и локальной истории.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MessageBody {
    Markdown(String),        // Открытый текст обычного сообщения.
    Call(Uuid),              // Идентификатор встречи из карточки.
    Poll(serde_json::Value), // Исходный payload опроса, включая устойчивые UUID вопросов и ответов.
    Encrypted {
        key_id: Uuid,       // Поколение ключа, которым зашифровали сообщение.
        ciphertext: String, // Непрозрачный зашифрованный конверт из API.
    },
    KeyService {
        payload: KeyServicePayload, // Запрос ключа, выдача, отказ или объявление поколения.
        canonical_id: Option<Uuid>, // UUID до размещения. `None`, если API оставил только публичный UUID.
    },
}

impl MessageBody {
    /// Даёт открытый текст обычного сообщения, пригодный для разбора ссылок.
    pub fn markdown(&self) -> Option<&str> {
        match self {
            Self::Markdown(text) => Some(text),
            Self::Encrypted { .. } | Self::KeyService { .. } | Self::Poll(_) | Self::Call(_) => {
                None
            }
        }
    }

    /// Готовит Markdown или шифротекст для общих колонок кэша.
    fn storage_parts(&self) -> (&str, Option<String>) {
        match self {
            Self::Markdown(text) => (text, None),
            Self::Encrypted { key_id, ciphertext } => (ciphertext, Some(key_id.to_string())),
            Self::KeyService { .. } => ("", None),
            Self::Poll(_) | Self::Call(_) => ("", None),
        }
    }

    /// Хранит служебное тело и канонический UUID отдельно от Markdown и шифротекста.
    fn key_service_parts(&self) -> Result<(Option<String>, Option<String>), StorageError> {
        match self {
            Self::KeyService {
                payload,
                canonical_id,
            } => {
                let data =
                    serde_json::to_string(payload).map_err(StorageError::KeyServicePayload)?;
                Ok((Some(data), canonical_id.map(|uuid| uuid.to_string())))
            }
            Self::Call(id) => Ok((
                Some(serde_json::json!({"kind":"call", "meet_uuid":id}).to_string()),
                None,
            )),
            Self::Poll(payload) => {
                let data =
                    serde_json::to_string(payload).map_err(StorageError::KeyServicePayload)?;
                Ok((Some(data), None))
            }
            _ => Ok((None, None)),
        }
    }

    /// Восстанавливает тело из соседних колонок, включая текст из старого кэша.
    fn from_storage(
        row: &rusqlite::Row<'_>,
        value: usize,
        key: usize,
        service: usize,
        canonical: usize,
    ) -> rusqlite::Result<Self> {
        if let Some(data) = row.get::<_, Option<String>>(service)? {
            let value: serde_json::Value = serde_json::from_str(&data).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    service,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            let canonical_id = row
                .get::<_, Option<String>>(canonical)?
                .map(|value| Uuid::parse_str(&value))
                .transpose()
                .map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        canonical,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
            if value.get("kind").and_then(serde_json::Value::as_str) == Some("call") {
                let id: Uuid =
                    serde_json::from_value(value["meet_uuid"].clone()).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            service,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                return Ok(Self::Call(id));
            }
            if value.get("kind").and_then(serde_json::Value::as_str) == Some("poll") {
                return Ok(Self::Poll(value));
            }
            let payload = serde_json::from_value(value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    service,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            return Ok(Self::KeyService {
                payload,
                canonical_id,
            });
        }
        let body = row.get(value)?;
        let Some(key_id) = row.get::<_, Option<String>>(key)? else {
            return Ok(Self::Markdown(body));
        };
        let key_id = Uuid::parse_str(&key_id).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                key,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        Ok(Self::Encrypted {
            key_id,
            ciphertext: body,
        })
    }
}

/// Сообщение мессенджера в локальной базе.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    pub id: String,        // Серверный идентификатор сообщения.
    pub body: MessageBody, // Открытый Markdown или зашифрованный конверт.
}

/// Адрес сообщения в журнале. Старые записи могут не содержать этот адрес.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MessagePlacement {
    pub stream_id: String, // Стрим, которому принадлежит сообщение.
    pub topic_id: String,  // Тема внутри стрима.
}

/// Изменение истории, которое сохраняем вместе с позицией журнала.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HistoryChange {
    Edit {
        message: Message,                        // Новое содержимое существующего сообщения.
        placement: Option<MessagePlacement>,     // Адрес из снимка, если сервер его передал.
        reactions: Option<Vec<MessageReaction>>, // Полный снимок реакций, если присутствует.
        starred: Option<bool>,                   // Личная отметка владельца события.
    },
    RemoveMessage(String), // UUID удалённого или больше не поддерживаемого сообщения.
    RemoveStream(String),  // UUID стрима, доступ к которому потерян.
    RemoveTopic(MessagePlacement), // Стрим и UUID удалённой темы.
}

/// Точные серверные флаги чтения, принятые в одной записи журнала.
pub(crate) struct EventReadMarks<'a> {
    pub flags: &'a [(Uuid, bool)], // Публичный UUID и состояние чтения каждой строки.
    pub scope: Option<HistoryScope>, // Область события, если сервер передал её явно.
}

/// Данные одной записи журнала. Пустые поля не меняют соответствующие таблицы.
#[derive(Default)]
pub(crate) struct EventWrite<'a> {
    pub message: Option<&'a Message>,                // Новое сообщение.
    pub metadata: Option<&'a HistoryMetadata>,       // Автор и серверное время нового сообщения.
    pub placement: Option<&'a MessagePlacement>,     // Стрим и тема нового сообщения.
    pub unread: Option<u32>,                         // Подтверждённый счётчик.
    pub notification_scope: Option<HistoryScope>,    // Область уведомления.
    pub history: Option<&'a HistoryChange>,          // Правка или удаление.
    pub created_read: Option<bool>,                  // Флаг в снимке нового сообщения.
    pub read_marks: Option<EventReadMarks<'a>>,      // Точные флаги и область события.
    pub own_reaction: Option<(Uuid, &'a str, bool)>, // Сообщение, эмодзи и выбор текущего пользователя.
    pub folder: Option<FolderChange>,                // Сверка состава папок или удаление связей.
    pub catalog_counts: Option<&'a CatalogCounts>,   // Абсолютные счётчики строки каталога.
    pub avatar: Option<AvatarEvent<'a>>,             // Изменение ссылки, сверка или удаление файла.
    pub media_invalidated: Option<Uuid>,             // UUID изменённого или удалённого вложения.
    pub checkpoint: bool, // Событие может задать начальную позицию журнала.
}

/// Число непрочитанных и позиция журнала, до которой оно уже учитывает изменения.
struct StoredUnread {
    count: u32,               // Готовое число непрочитанных сообщений.
    epoch_generation: String, // Метка журнала источника.
    epoch_version: i64,       // Номер события или позиция перед чтением из REST.
}

/// Результат обработки события в локальной базе.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyOutcome {
    Applied,   // Изменение обработано. Событие журнала также обновило позицию чтения.
    Duplicate, // Эта позиция уже обработана или находится позади сохранённой.
}

/// Результаты одной транзакции. Помогают опубликовать только записанные изменения.
pub(crate) struct AppliedEvent {
    pub outcome: ApplyOutcome,      // Была ли сохранена позиция источника.
    pub message_inserted: bool,     // Появилась ли новая строка с сообщением.
    pub created_body_updated: bool, // Снимок создания обновил уже известное тело.
    pub unread_changed: bool,       // Изменилось ли число непрочитанных.
    pub send_confirmed: bool,       // Закрыта ли строка очереди отправки.
    pub avatar_changed: Vec<Uuid>,  // Пользователи, чьи фото или состояния сверки изменились.
    pub history_changed: bool,      // Лента должна применить событие или сверить спорное тело.
    pub star_update: Option<(Uuid, bool, StarEvent)>, // Публичный UUID, флаг снимка и итог записи.
    pub reaction_message: Option<Uuid>, // Строка с обновлёнными группами реакций.
    pub read_scopes: Vec<HistoryScope>, // Темы, в которых обновились флаги известных строк.
    pub count_read_scope: Option<HistoryScope>, // Снижение счётчика требует сверить флаги области.
}

/// Причины, по которым локальная база не смогла прочитать или записать данные.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("the source epoch changed and requires recovery")]
    EpochChanged, // Метка журнала изменилась. Старую и новую позиции сравнить нельзя.
    #[error("the source cursor version exceeds the supported range")]
    CursorVersionOutOfRange, // Номер позиции нельзя представить в допустимом диапазоне SQLite.
    #[error("the storage connection lock is poisoned")]
    Poisoned, // Доступ к соединению потерян после паники под блокировкой.
    #[error("invalid messenger history page")]
    InvalidHistoryPage, // Страница не подходит по области, направлению или формату.
    #[error("invalid stored reaction projection")]
    ReactionProjection(#[source] serde_json::Error), // Не удалось записать группы реакций.
    #[error("invalid prepared message in the outbox")]
    InvalidPreparedSend, // Исходный снимок или его черновик не подходят для очереди.
    #[error("invalid durable chat key operation")]
    InvalidKeyLifecycle, // Параметры операции не удалось сохранить в журнале.
    #[error("invalid key service history payload")]
    KeyServicePayload(#[source] serde_json::Error), // Не удалось записать типизированное служебное тело.
    #[error("the catalog changed while the request was in flight")]
    StaleCatalog, // После начала запроса доступ к каналу изменился.
    #[error("the catalog was requested before the first event cursor")]
    CatalogBeforeCheckpoint, // Журнал начал чтение позже, чем началась загрузка списка.
    #[error("the local draft version must be a positive SQLite integer")]
    InvalidDraftVersion, // Версия черновика вышла за диапазон.
    #[error("invalid messenger draft record")]
    InvalidDraftRecord, // Хранилище вернуло повреждённый UUID или версию.
    #[error("invalid mail send reservation")]
    InvalidMailSendReservation, // Сохранённый резерв содержит повреждённый UUID.
    #[error("the draft access scope changed")]
    StaleDraftAccess, // Доступ отозван или журнал сброшен после захвата области.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error), // Исходная ошибка SQLite.
    #[error("the cached chat list has an invalid format")]
    Catalog(#[from] serde_json::Error), // Не удалось прочитать или записать снимок списка чатов.
    #[error("the cached folder snapshot has an invalid format")]
    FolderSnapshot(#[source] serde_json::Error), // Не удалось прочитать или записать папку или её элемент.
    #[error("the folder snapshot does not match the refresh scope")]
    InvalidFolderSnapshot, // Ответ содержит данные вне области запроса.
}

/// Локальное хранилище сообщений, счётчиков и позиций чтения.
pub struct Storage {
    connection: Mutex<Connection>, // Соединение с SQLite. Блокировка выдаёт его по одному запросу за раз.
    catalog_changes: tokio::sync::watch::Sender<u64>, // Сигнал об изменении каталога или запросе его сверки.
    folder_changes: tokio::sync::watch::Sender<u64>, // Сигнал об изменении данных папок после записи.
    catalog_checkpoints: tokio::sync::watch::Sender<u64>, // Сигнал о начальной позиции журнала.
}

impl Storage {
    /// Резервирует отправку до сетевого запроса. Запись переживает перезапуск.
    pub fn reserve_mail_send(
        &self,
        owner: &OwnerContext,
        mailbox: Uuid,
        draft: Uuid,
    ) -> Result<bool, StorageError> {
        self.reserve_mail_send_attempt(owner, mailbox, draft, &Uuid::new_v4().to_string())
    }

    /// Запоминает конкретный POST, которому принадлежит новый резерв.
    pub(crate) fn reserve_mail_send_attempt(
        &self,
        owner: &OwnerContext,
        mailbox: Uuid,
        draft: Uuid,
        attempt: &str,
    ) -> Result<bool, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let owner = serde_json::to_string(owner).map_err(|_| StorageError::Poisoned)?;
        let count = connection.execute(
            "INSERT OR IGNORE INTO mail_send_guards(owner, mailbox, draft, attempt) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![owner, mailbox.to_string(), draft.to_string(), attempt],
        )?;
        Ok(count == 1)
    }

    /// Удаляет резерв после подтверждённого результата отправки.
    pub fn finish_mail_send(
        &self,
        owner: &OwnerContext,
        mailbox: Uuid,
        draft: Uuid,
    ) -> Result<(), StorageError> {
        if let Some(attempt) = self.mail_send_attempt(owner, mailbox, draft)? {
            self.finish_mail_send_attempt(owner, mailbox, draft, &attempt)?;
        }
        Ok(())
    }

    /// Убирает только тот резерв, который был у подтверждённого запроса.
    pub(crate) fn finish_mail_send_attempt(
        &self,
        owner: &OwnerContext,
        mailbox: Uuid,
        draft: Uuid,
        attempt: &str,
    ) -> Result<(), StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let owner = serde_json::to_string(owner).map_err(|_| StorageError::Poisoned)?;
        connection.execute(
            "DELETE FROM mail_send_guards WHERE owner = ?1 AND mailbox = ?2 AND draft = ?3 AND attempt = ?4",
            rusqlite::params![owner, mailbox.to_string(), draft.to_string(), attempt],
        )?;
        Ok(())
    }

    /// Проверяет незавершённую отправку для списка черновиков.
    pub fn mail_send_pending(
        &self,
        owner: &OwnerContext,
        mailbox: Uuid,
        draft: Uuid,
    ) -> Result<bool, StorageError> {
        Ok(self.mail_send_attempt(owner, mailbox, draft)?.is_some())
    }

    /// Возвращает идентификатор резерва для очистки именно этого POST после сверки.
    pub(crate) fn mail_send_attempt(
        &self,
        owner: &OwnerContext,
        mailbox: Uuid,
        draft: Uuid,
    ) -> Result<Option<String>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let owner = serde_json::to_string(owner).map_err(|_| StorageError::Poisoned)?;
        Ok(connection.query_row(
            "SELECT attempt FROM mail_send_guards WHERE owner = ?1 AND mailbox = ?2 AND draft = ?3",
            rusqlite::params![owner, mailbox.to_string(), draft.to_string()], |row| row.get(0),
        ).optional()?)
    }

    /// Читает ящик и черновик каждого незавершённого отправления указанного владельца.
    pub(crate) fn list_mail_send_reservations(
        &self,
        owner: &OwnerContext,
    ) -> Result<Vec<(Uuid, Uuid)>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let owner = serde_json::to_string(owner).map_err(|_| StorageError::Poisoned)?;
        let mut query = connection.prepare(
            "SELECT mailbox, draft FROM mail_send_guards WHERE owner = ?1 ORDER BY mailbox, draft",
        )?;
        let mut rows = query.query([owner])?;
        let mut reservations = Vec::new();
        let parse = |value: String| {
            Uuid::parse_str(&value)
                .ok()
                .filter(|id| !id.is_nil())
                .ok_or(StorageError::InvalidMailSendReservation)
        };
        while let Some(row) = rows.next()? {
            reservations.push((parse(row.get(0)?)?, parse(row.get(1)?)?));
        }
        Ok(reservations)
    }

    /// Читает сохранённый список чатов этого владельца. Отсутствие записи означает первый запуск.
    pub(crate) fn chat_catalog(
        &self,
        owner: &OwnerContext,
    ) -> Result<Option<Vec<Chat>>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        catalog_counts::read_catalog(&connection, owner)
    }

    /// Проверяет точный файл строки до освобождения общей с отзывом доступа блокировки.
    pub(crate) fn with_catalog_avatar<T>(
        &self,
        owner: &OwnerContext,
        stream_id: Uuid,
        file_id: Uuid,
        read: impl FnOnce() -> T,
    ) -> Result<Option<T>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let found: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM messenger_catalog AS catalog, json_each(catalog.snapshot) AS chat
              WHERE catalog.account_id = ?1 AND catalog.server = ?2 AND catalog.organization_id = ?3
                AND catalog.project_id = ?4 AND catalog.user_id = ?5
                AND json_extract(chat.value, '$.id') = ?6
                AND json_extract(chat.value, '$.metadata.avatar_file_id') = ?7)",
            params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id,
                owner.user_id, stream_id.to_string(), file_id.to_string()],
            |row| row.get(0),
        )?;
        Ok(found.then(read))
    }

    /// Возвращает версию каталога перед началом сетевого запроса.
    pub(crate) fn catalog_revision(&self, owner: &OwnerContext) -> Result<i64, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        read_catalog_revision(&connection, owner)
    }

    /// Даёт сигнал после изменения каталога или записи запроса на его сверку.
    pub(crate) fn catalog_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.catalog_changes.subscribe()
    }

    /// Будит загрузку каталога при появлении исходной позиции журнала.
    pub(crate) fn catalog_checkpoints(&self) -> tokio::sync::watch::Receiver<u64> {
        self.catalog_checkpoints.subscribe()
    }

    /// Проверяет, мог ли журнал пропустить данные после начала загрузки списка.
    pub(crate) fn needs_catalog_reconciliation(
        &self,
        owner: &OwnerContext,
    ) -> Result<bool, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        catalog_counts::needs_reconciliation(&connection, owner)
    }

    /// Читает все нужные снимки и публикует их до освобождения блокировки базы.
    pub(crate) fn with_catalog_snapshots<T>(
        &self,
        owners: &[OwnerContext],
        publish: impl FnOnce(Vec<Option<CatalogSnapshot>>) -> T,
    ) -> Result<T, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let snapshots = owners
            .iter()
            .map(|owner| catalog_messages::read_snapshot(&connection, owner))
            .collect::<Result<_, _>>()?;
        Ok(publish(snapshots))
    }

    /// Заменяет снимок, если после начала запроса доступ и версия каталога не менялись.
    pub(crate) fn save_chat_catalog(
        &self,
        owner: &OwnerContext,
        snapshot: &str,
        revision: i64,
        fence: Option<&Cursor>,
    ) -> Result<(), StorageError> {
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if read_catalog_revision(&transaction, owner)? != revision {
            return Err(StorageError::StaleCatalog);
        }
        if catalog_counts::precedes_checkpoint(&transaction, owner, fence)? {
            return Err(StorageError::CatalogBeforeCheckpoint);
        }
        transaction.execute(
            "INSERT INTO messenger_catalog (account_id, server, organization_id, project_id, user_id, snapshot)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (account_id, server, organization_id, project_id, user_id)
             DO UPDATE SET snapshot = excluded.snapshot",
            params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id, snapshot],
        )?;
        if let Some(fence) = fence {
            catalog_counts::save_fence(&transaction, owner, fence)?;
        }
        bump_catalog_revision(&transaction, owner)?;
        folders::finish_catalog_refresh(&transaction, owner)?;
        transaction.commit()?;
        drop(connection);
        self.notify_catalog_change();
        Ok(())
    }

    /// Будит читателей каталога и папок после записи связанных данных.
    fn notify_catalog_change(&self) {
        self.notify_catalog_rows();
        self.notify_folder_change();
    }

    /// Просит перечитать строки каталога после записи сообщений.
    fn notify_catalog_rows(&self) {
        self.catalog_changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Открывает базу по пути и создаёт таблицы при необходимости.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        Self::initialize(Connection::open(path)?)
    }

    /// Создаёт базу в памяти для работы без файла.
    pub fn in_memory() -> Result<Self, StorageError> {
        Self::initialize(Connection::open_in_memory()?)
    }

    /// Подготавливает таблицы сообщений, счётчиков и позиций для переданного соединения.
    fn initialize(mut connection: Connection) -> Result<Self, StorageError> {
        connection.pragma_update(None, "foreign_keys", true)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute_batch(
            "CREATE TABLE IF NOT EXISTS mail_send_guards (
                owner TEXT NOT NULL,
                mailbox TEXT NOT NULL,
                draft TEXT NOT NULL,
                attempt TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (owner, mailbox, draft)
            );
            CREATE TABLE IF NOT EXISTS sync_cursors (
                account_id TEXT NOT NULL,
                server TEXT NOT NULL,
                organization_id TEXT NOT NULL,
                project_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                source TEXT NOT NULL,
                epoch_generation TEXT NOT NULL,
                epoch_version INTEGER NOT NULL CHECK (epoch_version >= 0),
                PRIMARY KEY (account_id, server, organization_id, project_id, user_id, source)
            );
            CREATE TABLE IF NOT EXISTS sync_messages (
                account_id TEXT NOT NULL,
                server TEXT NOT NULL,
                organization_id TEXT NOT NULL,
                project_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                message_id TEXT NOT NULL,
                text TEXT NOT NULL,
                stream_id TEXT,
                topic_id TEXT,
                PRIMARY KEY (account_id, server, organization_id, project_id, user_id, message_id)
            );
            CREATE TABLE IF NOT EXISTS messenger_notification_targets (
                account_id TEXT NOT NULL,
                server TEXT NOT NULL,
                organization_id TEXT NOT NULL,
                project_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                message_id TEXT NOT NULL,
                conversation_id TEXT NOT NULL,
                topic_id TEXT,
                PRIMARY KEY (account_id, server, organization_id, project_id, user_id, message_id)
            );
            CREATE TABLE IF NOT EXISTS messenger_catalog (
                account_id TEXT NOT NULL,
                server TEXT NOT NULL,
                organization_id TEXT NOT NULL,
                project_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                snapshot TEXT NOT NULL,
                PRIMARY KEY (account_id, server, organization_id, project_id, user_id)
            );
            CREATE TABLE IF NOT EXISTS messenger_catalog_revision (
                account_id TEXT NOT NULL, server TEXT NOT NULL, organization_id TEXT NOT NULL,
                project_id TEXT NOT NULL, user_id TEXT NOT NULL, revision INTEGER NOT NULL,
                PRIMARY KEY (account_id, server, organization_id, project_id, user_id)
            );
            CREATE TABLE IF NOT EXISTS messenger_unread (
                account_id TEXT NOT NULL,
                server TEXT NOT NULL,
                organization_id TEXT NOT NULL,
                project_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                count INTEGER NOT NULL CHECK (count >= 0),
                epoch_generation TEXT NOT NULL,
                epoch_version INTEGER NOT NULL CHECK (epoch_version >= 0),
                PRIMARY KEY (account_id, server, organization_id, project_id, user_id)
            );",
        )?;
        catalog_counts::initialize(&transaction)?;
        // Резервы старых клиентов остаются доступными для read-only сверки.
        let has_mail_attempt: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('mail_send_guards') WHERE name = 'attempt')",
            [], |row| row.get(0),
        )?;
        if !has_mail_attempt {
            transaction.execute_batch(
                "ALTER TABLE mail_send_guards ADD COLUMN attempt TEXT NOT NULL DEFAULT ''",
            )?;
        }
        // Старый кэш хранит только текст. У таких записей адрес остаётся неизвестным.
        let has_placement: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('sync_messages') WHERE name = 'stream_id')",
            [], |row| row.get(0),
        )?;
        if !has_placement {
            transaction.execute_batch(
                "ALTER TABLE sync_messages ADD COLUMN stream_id TEXT;
                ALTER TABLE sync_messages ADD COLUMN topic_id TEXT;",
            )?;
        }
        transaction.execute_batch("CREATE INDEX IF NOT EXISTS sync_messages_by_placement
            ON sync_messages (account_id, server, organization_id, project_id, user_id, stream_id, topic_id)")?;
        // Старые цели относятся к целому стриму личного разговора.
        let has_notification_topic: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('messenger_notification_targets') WHERE name = 'topic_id')",
            [], |row| row.get(0),
        )?;
        if !has_notification_topic {
            transaction.execute_batch(
                "ALTER TABLE messenger_notification_targets ADD COLUMN topic_id TEXT",
            )?;
        }
        history::initialize(&transaction)?;
        key_messages::initialize(&transaction)?;
        key_lifecycle::initialize(&transaction)?;
        outbox::initialize(&transaction)?;
        quick_reactions::initialize(&transaction)?;
        drafts::initialize(&transaction)?;
        folders::initialize(&transaction)?;
        avatars::initialize(&transaction)?;
        media::initialize(&transaction)?;
        transaction.commit()?;
        Ok(Self {
            connection: Mutex::new(connection),
            catalog_changes: tokio::sync::watch::channel(0).0,
            folder_changes: tokio::sync::watch::channel(0).0,
            catalog_checkpoints: tokio::sync::watch::channel(0).0,
        })
    }

    /// Проверяет, что сообщение сохранилось и синхронизация связала его с этим разговором.
    pub(crate) fn contains_notification_target(
        &self,
        target: &NotificationTarget,
    ) -> Result<bool, StorageError> {
        let owner = &target.context;
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        Ok(connection.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM messenger_notification_targets AS target
                 JOIN sync_messages USING (account_id, server, organization_id, project_id, user_id, message_id)
                 WHERE target.account_id = ?1 AND target.server = ?2 AND target.organization_id = ?3
                   AND target.project_id = ?4 AND target.user_id = ?5 AND target.message_id = ?6
                   AND target.conversation_id = ?7 AND target.topic_id IS ?8
                   AND sync_messages.stream_id = ?7
                   AND (?8 IS NULL OR sync_messages.topic_id = ?8)
             )",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id,
                target.message_id,
                target.scope.stream_id.to_string(),
                target.scope.topic_id.map(|id| id.to_string()),
            ],
            |row| row.get(0),
        )?)
    }

    /// Сверяет флаги и принадлежность точных сообщений группе под одной блокировкой.
    pub(crate) fn notification_messages_read(
        &self,
        owner: &OwnerContext,
        scope: HistoryScope,
        message_ids: &[Uuid],
    ) -> Result<bool, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let mut query = connection.prepare_cached(
            "SELECT EXISTS (
                 SELECT 1 FROM messenger_notification_targets AS target
                 JOIN sync_messages AS message USING (account_id, server, organization_id, project_id, user_id, message_id)
                 JOIN history_read_flags AS flags USING (account_id, server, organization_id, project_id, user_id, message_id)
                 WHERE target.account_id = ?1 AND target.server = ?2 AND target.organization_id = ?3
                   AND target.project_id = ?4 AND target.user_id = ?5 AND target.message_id = ?6
                   AND target.conversation_id = ?7 AND target.topic_id IS ?8
                   AND message.stream_id = ?7 AND (?8 IS NULL OR message.topic_id = ?8)
                   AND flags.is_read = 1
             )",
        )?;
        let stream = scope.stream_id.to_string();
        let topic = scope.topic_id.map(|id| id.to_string());
        for id in message_ids {
            let read = query.query_row(
                params![
                    owner.account_id.0,
                    owner.server,
                    owner.organization_id,
                    owner.project_id,
                    owner.user_id,
                    id.to_string(),
                    stream,
                    topic
                ],
                |row| row.get::<_, bool>(0),
            )?;
            if !read {
                return Ok(false);
            }
        }
        Ok(!message_ids.is_empty())
    }

    /// Читает позицию указанного источника для аккаунта и проекта. `None`, если её ещё нет.
    pub fn cursor(
        &self,
        owner: &OwnerContext,
        source: &str,
    ) -> Result<Option<Cursor>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        read_cursor(&connection, owner, source)
    }

    /// Ищет сообщение по идентификатору в пределах аккаунта и проекта.
    pub fn message(
        &self,
        owner: &OwnerContext,
        message_id: &str,
    ) -> Result<Option<Message>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        Ok(connection
            .query_row(
                "SELECT message_id, text, encryption_key_id, key_service_payload, key_service_canonical_id FROM sync_messages
                 WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3
                   AND project_id = ?4 AND user_id = ?5 AND message_id = ?6",
                params![
                    owner.account_id.0,
                    owner.server,
                    owner.organization_id,
                    owner.project_id,
                    owner.user_id,
                    message_id,
                ],
                |row| {
                    Ok(Message {
                        id: row.get(0)?,
                        body: MessageBody::from_storage(row, 1, 2, 3, 4)?,
                    })
                },
            )
            .optional()?)
    }

    /// Читает последнее подтверждённое сервером число непрочитанных.
    pub fn unread(&self, owner: &OwnerContext) -> Result<Option<u32>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        Ok(read_unread(&connection, owner)?.map(|saved| saved.count))
    }

    /// Убирает восстанавливаемые данные после остановки синхронизации всего профиля.
    /// Черновики, очередь, защита доступа к черновикам и файлы остаются доступны после запуска.
    pub fn clear_rebuildable_messenger_cache(&self) -> Result<(), StorageError> {
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "DELETE FROM sync_cursors WHERE source = ?1",
            [crate::messenger::SOURCE_ID],
        )?;
        transaction.execute_batch(
            "DELETE FROM history_windows;
             DELETE FROM history_changes;
             DELETE FROM history_read_flags;
             DELETE FROM history_star_flags;
             DELETE FROM sync_messages;
             DELETE FROM messenger_notification_targets;
             DELETE FROM messenger_unread;
             DELETE FROM messenger_catalog;
             DELETE FROM messenger_catalog_counts;
             DELETE FROM messenger_catalog_fence;
             DELETE FROM messenger_catalog_checkpoint;
             DELETE FROM messenger_folders;
             DELETE FROM messenger_folder_state;
             DELETE FROM messenger_folder_refresh;
             DELETE FROM directory_avatars;
             DELETE FROM directory_avatar_state;
             DELETE FROM messenger_media_refs;
             DELETE FROM messenger_web_links;",
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Очищает восстанавливаемые данные одного владельца после остановки синхронизации.
    pub fn clear_owner_messenger_cache(&self, owner: &OwnerContext) -> Result<(), StorageError> {
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "DELETE FROM sync_cursors WHERE account_id = ?1 AND server = ?2
             AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5 AND source = ?6",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id,
                crate::messenger::SOURCE_ID
            ],
        )?;
        history::reset(&transaction, owner)?;
        media::reset(&transaction, owner)?;
        folders::reset(&transaction, owner)?;
        avatars::reset(&transaction, owner)?;
        bump_catalog_revision(&transaction, owner)?;
        for table in [
            "sync_messages",
            "messenger_notification_targets",
            "messenger_unread",
            "messenger_catalog",
            "messenger_catalog_fence",
            "messenger_catalog_counts",
            "messenger_catalog_checkpoint",
        ] {
            transaction.execute(
                &format!(
                    "DELETE FROM {table} WHERE account_id = ?1 AND server = ?2
                    AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5"
                ),
                params![
                    owner.account_id.0,
                    owner.server,
                    owner.organization_id,
                    owner.project_id,
                    owner.user_id
                ],
            )?;
        }
        transaction.commit()?;
        drop(connection);
        self.notify_catalog_change();
        Ok(())
    }

    /// Удаляет непригодную позицию и зависимые данные владельца одной транзакцией.
    pub(crate) fn reset_source(
        &self,
        owner: &OwnerContext,
        source: &str,
    ) -> Result<(), StorageError> {
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let owner_params = params![
            owner.account_id.0,
            owner.server,
            owner.organization_id,
            owner.project_id,
            owner.user_id
        ];
        transaction.execute(
            "DELETE FROM sync_cursors WHERE account_id = ?1 AND server = ?2
             AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5 AND source = ?6",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id,
                source
            ],
        )?;
        let reset_messenger = source == crate::messenger::SOURCE_ID;
        if reset_messenger {
            history::reset(&transaction, owner)?;
            media::reset(&transaction, owner)?;
            drafts::invalidate_owner(&transaction, owner)?;
            folders::reset(&transaction, owner)?;
            avatars::reset(&transaction, owner)?;
            bump_catalog_revision(&transaction, owner)?;
            for table in [
                "sync_messages",
                "messenger_notification_targets",
                "messenger_unread",
                "messenger_catalog",
                "messenger_catalog_fence",
                "messenger_catalog_counts",
                "messenger_catalog_checkpoint",
            ] {
                transaction.execute(
                    &format!(
                        "DELETE FROM {table} WHERE account_id = ?1
                    AND server = ?2 AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5"
                    ),
                    owner_params,
                )?;
            }
        }
        transaction.commit()?;
        drop(connection);
        if reset_messenger {
            self.notify_catalog_change();
        }
        Ok(())
    }

    /// Записывает снимок REST, сохраняя текущую позицию чтения журнала.
    pub(crate) fn apply_unread_baseline(
        &self,
        owner: &OwnerContext,
        cursor: &Cursor,
        count: u32,
    ) -> Result<bool, StorageError> {
        let epoch_version = i64::try_from(cursor.epoch_version)
            .map_err(|_| StorageError::CursorVersionOutOfRange)?;
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = write_unread(
            &transaction,
            owner,
            &cursor.epoch_generation,
            epoch_version,
            count,
            true,
        )?;
        transaction.commit()?;
        drop(connection);
        if changed {
            self.notify_folder_change();
        }
        Ok(changed)
    }

    /// Записывает изменение и позицию одной транзакцией.
    /// Пропускает повторную позицию и возвращает ошибку при смене метки журнала.
    pub(crate) fn apply(
        &self,
        owner: &OwnerContext,
        source: &str,
        cursor: &Cursor,
        change: EventWrite<'_>,
    ) -> Result<AppliedEvent, StorageError> {
        let epoch_version = i64::try_from(cursor.epoch_version)
            .map_err(|_| StorageError::CursorVersionOutOfRange)?;
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let previous = read_cursor(&transaction, owner, source)?;
        if let Some(previous) = &previous {
            if previous.epoch_generation != cursor.epoch_generation {
                return Err(StorageError::EpochChanged);
            }
            if previous.epoch_version >= cursor.epoch_version {
                return Ok(AppliedEvent {
                    outcome: ApplyOutcome::Duplicate,
                    message_inserted: false,
                    created_body_updated: false,
                    unread_changed: false,
                    send_confirmed: false,
                    avatar_changed: Vec::new(),
                    history_changed: false,
                    reaction_message: None,
                    star_update: None,
                    read_scopes: Vec::new(),
                    count_read_scope: None,
                });
            }
        }

        let initial_checkpoint =
            source == crate::messenger::SOURCE_ID && change.checkpoint && previous.is_none();
        if initial_checkpoint {
            catalog_counts::record_checkpoint(&transaction, owner, cursor)?;
        }

        let history_changed = if let Some(history) = change.history {
            match history::before_change(&transaction, owner, history)? {
                history::HistoryEventEffect::Write => {
                    history::forget_read(&transaction, owner, history)?;
                    history::forget_star(&transaction, owner, history)?;
                    apply_history(&transaction, owner, history)?;
                    if source == crate::messenger::SOURCE_ID {
                        apply_media_history(&transaction, owner, history)?;
                    }
                    true
                }
                history::HistoryEventEffect::Reconcile
                | history::HistoryEventEffect::PollUpdated => true,
                history::HistoryEventEffect::Known => false,
            }
        } else {
            false
        };
        let star_update = if source == crate::messenger::SOURCE_ID
            && let Some(HistoryChange::Edit {
                message,
                placement: Some(placement),
                starred: Some(starred),
                ..
            }) = change.history
            && let (Ok(message_id), Ok(stream_id), Ok(topic_id)) = (
                message.id.parse::<Uuid>(),
                placement.stream_id.parse::<Uuid>(),
                placement.topic_id.parse::<Uuid>(),
            )
            && ![message_id, stream_id, topic_id].iter().any(Uuid::is_nil)
        {
            let outcome = history::apply_star_event(
                &transaction,
                owner,
                crate::messenger::message_actions::MessageTarget {
                    scope: HistoryScope {
                        stream_id,
                        topic_id: Some(topic_id),
                    },
                    topic_id,
                    message_id,
                },
                *starred,
            )?;
            Some((message_id, *starred, outcome))
        } else {
            None
        };
        let mut reaction_message = None;
        if source == crate::messenger::SOURCE_ID {
            if let Some(HistoryChange::Edit {
                message,
                reactions: Some(reactions),
                ..
            }) = change.history
                && let Ok(id) = Uuid::parse_str(&message.id)
                && history::apply_reaction_aggregate(&transaction, owner, &message.id, reactions)?
            {
                reaction_message = Some(id);
            }
            if let Some((id, emoji, selected)) = change.own_reaction
                && history::apply_own_reaction(
                    &transaction,
                    owner,
                    &id.to_string(),
                    emoji,
                    selected,
                )?
            {
                reaction_message = Some(id);
            }
        }
        if source == crate::messenger::SOURCE_ID
            && let Some(file_id) = change.media_invalidated
        {
            media::invalidate_cached_file(&transaction, owner, file_id)?;
        }

        let mut folder_changed = false;
        let mut catalog_changed = false;
        if source == crate::messenger::SOURCE_ID {
            match change.history {
                Some(HistoryChange::RemoveStream(stream)) => {
                    remove_catalog_stream(&transaction, owner, stream)?;
                    folders::remove_stream(&transaction, owner, stream)?;
                    outbox::reject_revoked(&transaction, owner, stream, None)?;
                    drafts::revoke(&transaction, owner, stream, None)?;
                    catalog_changed = true;
                }
                Some(HistoryChange::RemoveTopic(address)) => {
                    remove_catalog_topic(&transaction, owner, address)?;
                    catalog_counts::remove_scope(
                        &transaction,
                        owner,
                        &address.stream_id,
                        Some(&address.topic_id),
                    )?;
                    outbox::reject_revoked(
                        &transaction,
                        owner,
                        &address.stream_id,
                        Some(&address.topic_id),
                    )?;
                    drafts::revoke(
                        &transaction,
                        owner,
                        &address.stream_id,
                        Some(&address.topic_id),
                    )?;
                    catalog_changed = true;
                }
                Some(HistoryChange::RemoveMessage(message)) => {
                    catalog_changed |= remove_catalog_last_message(&transaction, owner, message)?;
                }
                _ => {}
            }
            if let Some(change) = change.folder {
                let result = folders::apply_change(&transaction, owner, change)?;
                folder_changed = result.folders;
                catalog_changed |= result.catalog;
            }
            if let Some(AvatarEvent::FileDeleted { file_id }) = change.avatar {
                catalog_changed |= remove_catalog_avatar(&transaction, owner, file_id)?;
            }
        }

        let (counts_changed, count_read_scope) = if source == crate::messenger::SOURCE_ID
            && let Some(counts) = change.catalog_counts
        {
            let previous = catalog_counts::previous_total(&transaction, owner, counts)?;
            let changed = catalog_counts::apply(&transaction, owner, cursor, counts)?;
            let decreased = previous.map_or(counts.total == 0, |previous| {
                i64::from(counts.total) < previous
            });
            let scope = (changed && decreased).then_some(HistoryScope {
                stream_id: counts.stream_id,
                topic_id: counts.topic_id,
            });
            (changed, scope)
        } else {
            (false, None)
        };
        let mut created_body_updated = false;
        let message_inserted = if let Some(message) = change.message
            && history::before_creation(&transaction, owner, &message.id)?
        {
            let (body, key_id) = message.body.storage_parts();
            let (service, canonical) = message.body.key_service_parts()?;
            let inserted = transaction.execute(
                "INSERT INTO sync_messages
                 (account_id, server, organization_id, project_id, user_id, message_id, text, stream_id, topic_id, author_id, created_at, updated_at, encryption_key_id, key_service_payload, key_service_canonical_id, native_source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
             ON CONFLICT (account_id, server, organization_id, project_id, user_id, message_id)
             DO NOTHING",
                params![
                    owner.account_id.0,
                    owner.server,
                    owner.organization_id,
                    owner.project_id,
                    owner.user_id,
                    message.id,
                    body,
                    change.placement.map(|address| address.stream_id.clone()).or_else(|| change.notification_scope.map(|scope| scope.stream_id.to_string())),
                    change.placement.map(|address| address.topic_id.clone()).or_else(|| change.notification_scope.and_then(|scope| scope.topic_id).map(|id| id.to_string())),
                    change.metadata.and_then(|metadata| metadata.author_id).map(|id| id.to_string()),
                    change.metadata.map(|metadata| metadata.created_at.as_str()),
                    change.metadata.and_then(|metadata| metadata.updated_at.as_ref()).map(HistoryTime::as_str),
                    key_id,
                    service,
                    canonical,
                    change.metadata.and_then(|metadata| metadata.native_source),
                ],
            )? != 0;
            if inserted {
                let revision = history::record_creation(
                    &transaction,
                    owner,
                    message,
                    change.placement,
                    change.metadata,
                )?;
                if source == crate::messenger::SOURCE_ID
                    && let (Some(read), Ok(id)) = (change.created_read, message.id.parse())
                {
                    // При создании сохранённый флаг уже мог прийти отдельным событием.
                    history::write_read(&transaction, owner, id, read, revision, Some(0))?;
                }
                if source == crate::messenger::SOURCE_ID {
                    history::project_media_message(&transaction, owner, &message.id)?;
                }
            } else if source == crate::messenger::SOURCE_ID {
                created_body_updated =
                    history::promote_call(&transaction, owner, message, change.placement)?
                        || matches!(
                            history::polls::apply_event(
                                &transaction,
                                owner,
                                message,
                                change.placement
                            )?,
                            Some(history::HistoryEventEffect::PollUpdated)
                        );
            }
            inserted
        } else {
            false
        };
        let read_scopes = if source == crate::messenger::SOURCE_ID
            && let Some(read) = change.read_marks
        {
            history::apply_read_event(&transaction, owner, read.flags, read.scope)?
        } else {
            Vec::new()
        };
        // Защищённую отправку закрывает только тот же зашифрованный снимок.
        let send_confirmed = if source == crate::messenger::SOURCE_ID
            && let (Some(message), Some(placement), Some(metadata)) =
                (change.message, change.placement, change.metadata)
        {
            outbox::confirm(
                &transaction,
                owner,
                &message.id,
                &placement.stream_id,
                &placement.topic_id,
                metadata.author_id,
                &message.body,
            )?
        } else {
            false
        };
        // Цель уведомления доступна вместе с новым сообщением и его курсором.
        if message_inserted
            && let (Some(message), Some(scope)) = (change.message, change.notification_scope)
            && message.body.markdown().is_some()
        {
            transaction.execute(
                "INSERT INTO messenger_notification_targets
                 (account_id, server, organization_id, project_id, user_id, message_id, conversation_id, topic_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    owner.account_id.0,
                    owner.server,
                    owner.organization_id,
                    owner.project_id,
                    owner.user_id,
                    message.id,
                    scope.stream_id.to_string(),
                    scope.topic_id.map(|id| id.to_string()),
                ],
            )?;
        }
        let unread_changed = match change.unread {
            Some(count) => write_unread(
                &transaction,
                owner,
                &cursor.epoch_generation,
                epoch_version,
                count,
                false,
            )?,
            None => false,
        };
        let avatar_changed = if source == crate::messenger::SOURCE_ID
            && let Some(event) = change.avatar
        {
            avatars::apply(&transaction, owner, event)?
        } else {
            Vec::new()
        };
        transaction.execute(
            "INSERT INTO sync_cursors
                 (account_id, server, organization_id, project_id, user_id,
                  source, epoch_generation, epoch_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (account_id, server, organization_id, project_id, user_id, source)
             DO UPDATE SET epoch_version = excluded.epoch_version",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id,
                source,
                cursor.epoch_generation,
                epoch_version,
            ],
        )?;
        transaction.commit()?;
        drop(connection);
        if initial_checkpoint {
            self.catalog_checkpoints
                .send_modify(|version| *version = version.wrapping_add(1));
        }
        if catalog_changed || counts_changed {
            self.notify_catalog_change();
        } else {
            if source == crate::messenger::SOURCE_ID
                && (message_inserted || history_changed || created_body_updated)
            {
                self.notify_catalog_rows();
            }
            if folder_changed || unread_changed {
                self.notify_folder_change();
            }
        }
        Ok(AppliedEvent {
            outcome: ApplyOutcome::Applied,
            message_inserted,
            created_body_updated,
            unread_changed,
            send_confirmed,
            avatar_changed,
            history_changed,
            star_update,
            reaction_message,
            read_scopes,
            count_read_scope,
        })
    }
}

/// Читает сохранённый каталог одного владельца внутри общей блокировки базы.
fn read_chat_catalog(
    connection: &Connection,
    owner: &OwnerContext,
) -> Result<Option<String>, StorageError> {
    Ok(connection
        .query_row(
            "SELECT snapshot FROM messenger_catalog WHERE account_id = ?1 AND server = ?2
         AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id
            ],
            |row| row.get(0),
        )
        .optional()?)
}

/// Читает ревизию каталога. Ноль означает отсутствие его записей и изменений.
fn read_catalog_revision(
    connection: &Connection,
    owner: &OwnerContext,
) -> Result<i64, StorageError> {
    Ok(connection
        .query_row(
            "SELECT revision FROM messenger_catalog_revision WHERE account_id = ?1 AND server = ?2
         AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id
            ],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

/// Удаляет канал и увеличивает версию в той же транзакции, что и позиция журнала.
fn remove_catalog_stream(
    connection: &Connection,
    owner: &OwnerContext,
    stream: &str,
) -> Result<(), StorageError> {
    catalog_counts::remove_scope(connection, owner, stream, None)?;
    update_catalog_after_removal(connection, owner, true, |chats| {
        chats.retain(|chat| chat.id.to_string() != stream);
        true
    })?;
    Ok(())
}

/// Убирает удалённую тему, её маршрут по умолчанию и превью канала из этой темы.
fn remove_catalog_topic(
    connection: &Connection,
    owner: &OwnerContext,
    address: &MessagePlacement,
) -> Result<(), StorageError> {
    update_catalog_after_removal(connection, owner, true, |chats| {
        let Some(chat) = chats
            .iter_mut()
            .find(|chat| chat.id.to_string() == address.stream_id)
        else {
            return false;
        };
        let mut changed = false;
        if let Some(index) = chat
            .topics
            .iter()
            .position(|topic| topic.id.to_string() == address.topic_id)
        {
            let topic = chat.topics.remove(index);
            if chat.metadata.last_message_id == topic.metadata.last_message_id {
                chat.metadata.last_message_id = None;
            }
            changed = true;
        }
        if chat
            .metadata
            .default_topic_id
            .is_some_and(|id| id.to_string() == address.topic_id)
        {
            chat.metadata.default_topic_id = None;
            changed = true;
        }
        changed
    })?;
    Ok(())
}

/// Сбрасывает указатели на удалённое последнее сообщение до следующего снимка сервера.
fn remove_catalog_last_message(
    connection: &Connection,
    owner: &OwnerContext,
    message: &str,
) -> Result<bool, StorageError> {
    let Ok(message) = message.parse::<uuid::Uuid>() else {
        return Ok(false);
    };
    update_catalog_after_removal(connection, owner, false, |chats| {
        let mut changed = false;
        for chat in chats {
            if chat.metadata.last_message_id == Some(message) {
                chat.metadata.last_message_id = None;
                changed = true;
            }
            for topic in &mut chat.topics {
                if topic.metadata.last_message_id == Some(message) {
                    topic.metadata.last_message_id = None;
                    changed = true;
                }
            }
        }
        changed
    })
}

/// Убирает удалённый файл из строк каталога до публикации следующего снимка.
fn remove_catalog_avatar(
    connection: &Connection,
    owner: &OwnerContext,
    file_id: Uuid,
) -> Result<bool, StorageError> {
    update_catalog_after_removal(connection, owner, false, |chats| {
        let mut changed = false;
        for chat in chats
            .iter_mut()
            .filter(|chat| chat.metadata.avatar_file_id == Some(file_id))
        {
            chat.metadata.avatar_file_id = None;
            changed = true;
        }
        changed
    })
}

/// Сохраняет изменение каталога и меняет ревизию, чтобы старый HTTP-запрос его не отменил.
fn update_catalog_after_removal(
    connection: &Connection,
    owner: &OwnerContext,
    revoked_scope: bool,
    update: impl FnOnce(&mut Vec<crate::messenger::catalog::Chat>) -> bool,
) -> Result<bool, StorageError> {
    let mut changed = false;
    if let Some(snapshot) = read_chat_catalog(connection, owner)? {
        let mut chats: Vec<crate::messenger::catalog::Chat> = serde_json::from_str(&snapshot)?;
        changed = update(&mut chats);
        if changed {
            let snapshot = serde_json::to_string(&chats)?;
            connection.execute(
                "UPDATE messenger_catalog SET snapshot = ?6 WHERE account_id = ?1 AND server = ?2
             AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5",
                params![
                    owner.account_id.0,
                    owner.server,
                    owner.organization_id,
                    owner.project_id,
                    owner.user_id,
                    snapshot
                ],
            )?;
        }
    }
    if !changed && !revoked_scope {
        return Ok(false);
    }
    bump_catalog_revision(connection, owner)?;
    Ok(changed)
}

/// Увеличивает версию, чтобы более ранний запрос каталога нельзя было сохранить.
fn bump_catalog_revision(
    connection: &Connection,
    owner: &OwnerContext,
) -> Result<(), StorageError> {
    connection.execute(
        "INSERT INTO messenger_catalog_revision VALUES (?1, ?2, ?3, ?4, ?5, 1)
         ON CONFLICT (account_id, server, organization_id, project_id, user_id)
         DO UPDATE SET revision = revision + 1",
        params![
            owner.account_id.0,
            owner.server,
            owner.organization_id,
            owner.project_id,
            owner.user_id
        ],
    )?;
    Ok(())
}

/// Меняет ссылки на вложения в той же транзакции, что и история с курсором.
fn apply_media_history(
    connection: &Connection,
    owner: &OwnerContext,
    change: &HistoryChange,
) -> Result<(), StorageError> {
    match change {
        HistoryChange::Edit { message, .. } => {
            history::project_media_message(connection, owner, &message.id)?;
        }
        HistoryChange::RemoveMessage(id) if let Ok(id) = id.parse() => {
            media::remove_message_refs(connection, owner, id)?;
        }
        HistoryChange::RemoveStream(id) if let Ok(stream_id) = id.parse() => {
            media::revoke_scope(
                connection,
                owner,
                HistoryScope {
                    stream_id,
                    topic_id: None,
                },
            )?;
        }
        HistoryChange::RemoveTopic(address)
            if let (Ok(stream_id), Ok(topic_id)) =
                (address.stream_id.parse(), address.topic_id.parse()) =>
        {
            media::revoke_scope(
                connection,
                owner,
                HistoryScope {
                    stream_id,
                    topic_id: Some(topic_id),
                },
            )?;
        }
        _ => {}
    }
    Ok(())
}

/// Обновляет содержимое или удаляет затронутые строки и цели уведомлений.
fn apply_history(
    connection: &Connection,
    owner: &OwnerContext,
    history: &HistoryChange,
) -> Result<(), StorageError> {
    match history {
        HistoryChange::Edit {
            message, placement, ..
        } => {
            let (body, key_id) = message.body.storage_parts();
            let (service, canonical) = message.body.key_service_parts()?;
            connection.execute(
                "UPDATE sync_messages SET text = ?7, stream_id = COALESCE(?8, stream_id),
                   topic_id = COALESCE(?9, topic_id), encryption_key_id = ?10, key_service_payload = ?11,
                   key_service_canonical_id = CASE WHEN ?11 IS NULL THEN NULL ELSE COALESCE(?12, key_service_canonical_id) END
                 WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3 AND project_id = ?4
                   AND user_id = ?5 AND message_id = ?6",
                params![
                    owner.account_id.0,
                    owner.server,
                    owner.organization_id,
                    owner.project_id,
                    owner.user_id,
                    message.id,
                    body,
                    placement.as_ref().map(|address| &address.stream_id),
                    placement.as_ref().map(|address| &address.topic_id),
                    key_id, service, canonical,
                ],
            )?;
            if service.is_some() {
                connection.execute(
                    "DELETE FROM messenger_notification_targets WHERE account_id = ?1 AND server = ?2
                     AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5 AND message_id = ?6",
                    params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id,
                        owner.user_id, message.id],
                )?;
            } else if let Some(address) = placement {
                connection.execute(
                    "DELETE FROM messenger_notification_targets WHERE account_id = ?1 AND server = ?2
                     AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5
                     AND message_id = ?6 AND (conversation_id <> ?7 OR (topic_id IS NOT NULL AND topic_id <> ?8))",
                    params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id,
                        owner.user_id, message.id, address.stream_id, address.topic_id],
                )?;
            }
            return Ok(());
        }
        HistoryChange::RemoveMessage(id) => {
            connection.execute(
                "DELETE FROM sync_messages WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3
                 AND project_id = ?4 AND user_id = ?5 AND message_id = ?6",
                params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id, id],
            )?;
        }
        HistoryChange::RemoveStream(_) | HistoryChange::RemoveTopic(_) => {
            let (stream, topic) = match history {
                HistoryChange::RemoveStream(id) => (id, None),
                HistoryChange::RemoveTopic(address) => {
                    (&address.stream_id, Some(&address.topic_id))
                }
                _ => unreachable!(),
            };
            // Записи без адреса могли принадлежать отозванному стриму или теме.
            connection.execute(
                "DELETE FROM sync_messages WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3
                 AND project_id = ?4 AND user_id = ?5
                 AND (stream_id IS NULL OR (stream_id = ?6 AND (?7 IS NULL OR topic_id IS NULL OR topic_id = ?7)))",
                params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id, stream, topic],
            )?;
        }
    }
    connection.execute(
        "DELETE FROM messenger_notification_targets AS target WHERE account_id = ?1 AND server = ?2
         AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5 AND NOT EXISTS (
             SELECT 1 FROM sync_messages AS message WHERE message.account_id = ?1 AND message.server = ?2
               AND message.organization_id = ?3 AND message.project_id = ?4 AND message.user_id = ?5
               AND message.message_id = target.message_id
         )",
        params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id],
    )?;
    Ok(())
}

/// Читает число и позицию счётчика в рамках аккаунта и проекта.
fn read_unread(
    connection: &Connection,
    owner: &OwnerContext,
) -> Result<Option<StoredUnread>, StorageError> {
    Ok(connection
        .query_row(
            "SELECT count, epoch_generation, epoch_version FROM messenger_unread
             WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3
               AND project_id = ?4 AND user_id = ?5",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id
            ],
            |row| {
                Ok(StoredUnread {
                    count: row.get(0)?,
                    epoch_generation: row.get(1)?,
                    epoch_version: row.get(2)?,
                })
            },
        )
        .optional()?)
}

/// Записывает число из более свежего снимка. Возвращает, изменилось ли отображаемое число.
fn write_unread(
    connection: &Connection,
    owner: &OwnerContext,
    epoch_generation: &str,
    epoch_version: i64,
    count: u32,
    from_rest: bool,
) -> Result<bool, StorageError> {
    let previous = read_unread(connection, owner)?;
    if let Some(saved) = &previous
        && saved.epoch_generation == epoch_generation
        && (saved.epoch_version > epoch_version
            || (saved.epoch_version == epoch_version && !from_rest))
    {
        // Ответ REST уже учитывает события до позиции, которую прочитали перед запросом.
        return Ok(false);
    }
    connection.execute(
        "INSERT INTO messenger_unread
         (account_id, server, organization_id, project_id, user_id, count, epoch_generation, epoch_version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (account_id, server, organization_id, project_id, user_id)
         DO UPDATE SET count = excluded.count, epoch_generation = excluded.epoch_generation,
                       epoch_version = excluded.epoch_version",
        params![
            owner.account_id.0,
            owner.server,
            owner.organization_id,
            owner.project_id,
            owner.user_id,
            count,
            epoch_generation,
            epoch_version,
        ],
    )?;
    Ok(previous.is_none_or(|saved| saved.count != count))
}

/// Читает позицию через переданное соединение, в том числе внутри транзакции.
fn read_cursor(
    connection: &Connection,
    owner: &OwnerContext,
    source: &str,
) -> Result<Option<Cursor>, StorageError> {
    let saved = connection
        .query_row(
            "SELECT epoch_generation, epoch_version FROM sync_cursors
             WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3
               AND project_id = ?4 AND user_id = ?5 AND source = ?6",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id,
                source,
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?;
    saved
        .map(|(epoch_generation, epoch_version)| {
            Ok(Cursor {
                epoch_generation,
                epoch_version: u64::try_from(epoch_version)
                    .map_err(|_| StorageError::CursorVersionOutOfRange)?,
            })
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::AccountId;

    /// Записывает тестовое событие с сообщением.
    fn apply_message(
        storage: &Storage,
        owner: &OwnerContext,
        source: &str,
        cursor: Cursor,
        message: Message,
    ) -> Result<ApplyOutcome, StorageError> {
        storage
            .apply(
                owner,
                source,
                &cursor,
                EventWrite {
                    message: Some(&message),
                    ..Default::default()
                },
            )
            .map(|saved| saved.outcome)
    }

    const SOURCE: &str = "messenger";

    /// Возвращает владельца данных для тестов хранилища.
    fn owner() -> OwnerContext {
        OwnerContext {
            account_id: AccountId("account".into()),
            server: "workspace.test".into(),
            organization_id: "organization".into(),
            project_id: "project".into(),
            user_id: "user".into(),
        }
    }

    /// Проверяет, что очистка оставляет сообщения и позицию другого владельца.
    #[test]
    fn clear_cache_preserves_other_owner() {
        let storage = Storage::in_memory().unwrap();
        let first = owner();
        let mut second = first.clone();
        second.project_id = "other".into();
        for owner in [&first, &second] {
            apply_message(
                &storage,
                owner,
                crate::messenger::SOURCE_ID,
                cursor("epoch", 1),
                message("message", "Текст"),
            )
            .unwrap();
        }
        storage.clear_owner_messenger_cache(&first).unwrap();
        assert!(storage.message(&first, "message").unwrap().is_none());
        assert!(
            storage
                .cursor(&first, crate::messenger::SOURCE_ID)
                .unwrap()
                .is_none()
        );
        assert!(storage.message(&second, "message").unwrap().is_some());
        assert!(
            storage
                .cursor(&second, crate::messenger::SOURCE_ID)
                .unwrap()
                .is_some()
        );
    }

    /// Собирает тестовую позицию из метки и номера события.
    fn cursor(epoch_generation: &str, epoch_version: u64) -> Cursor {
        Cursor {
            epoch_generation: epoch_generation.into(),
            epoch_version,
        }
    }

    /// Создаёт тестовое сообщение с заданным текстом и идентификатором.
    fn message(id: &str, text: &str) -> Message {
        Message {
            id: id.into(),
            body: MessageBody::Markdown(text.into()),
        }
    }

    /// Очистка удаляет историю, ссылки и позицию журнала, сохраняя черновик и очередь.
    #[test]
    fn rebuildable_cache_reset_keeps_drafts_and_outbox() {
        let storage = Storage::in_memory().unwrap();
        let owner = owner();
        let scope = DraftScope {
            stream_id: Uuid::from_u128(1),
            topic_id: Uuid::from_u128(2),
        };
        let access = storage.prepare_draft_access(&owner, scope).unwrap();
        let draft = PlaintextDraft {
            id: Uuid::from_u128(3),
            version: 1,
            markdown: "Черновик".into(),
            replies: None,
        };
        storage.save_plaintext_draft(&access, &draft).unwrap();
        let queued = PreparedSend {
            canonical_id: Uuid::from_u128(4),
            public_id: Uuid::from_u128(5),
            stream_id: scope.stream_id,
            topic_id: scope.topic_id,
            body: PreparedSendBody::Markdown("Ждёт отправки".into()),
        };
        storage.save_prepared_send(&owner, &queued).unwrap();
        let source = crate::messenger::SOURCE_ID;
        let old = message(
            &Uuid::from_u128(6).to_string(),
            "[Ссылка](https://workspace.test/document)",
        );
        let placement = MessagePlacement {
            stream_id: scope.stream_id.to_string(),
            topic_id: scope.topic_id.to_string(),
        };
        let metadata = HistoryMetadata {
            native_source: None,
            author_id: None,
            created_at: HistoryTime::parse("2026-01-01T00:00:00Z").unwrap(),
            updated_at: None,
        };
        storage
            .apply(
                &owner,
                source,
                &cursor("epoch", 1),
                EventWrite {
                    message: Some(&old),
                    placement: Some(&placement),
                    metadata: Some(&metadata),
                    ..Default::default()
                },
            )
            .unwrap();
        let link_count = || -> i64 {
            storage
                .connection
                .lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM messenger_web_links", [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        assert_eq!(link_count(), 1);
        storage.clear_rebuildable_messenger_cache().unwrap();
        assert!(storage.cursor(&owner, source).unwrap().is_none());
        assert!(storage.message(&owner, &old.id).unwrap().is_none());
        assert_eq!(link_count(), 0);
        assert_eq!(storage.pending_sends(&owner).unwrap(), [queued]);
        let saved = storage
            .read_plaintext_draft(&access, Some(draft.id))
            .unwrap()
            .unwrap();
        assert_eq!(saved.markdown, draft.markdown);
    }

    /// Проверяет запись очереди после закрытия базы, повторного сохранения и сброса источника.
    #[test]
    fn prepared_send_survives_reopen_duplicate_and_source_reset() {
        use uuid::Uuid;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.sqlite");
        let a = owner();
        let b = OwnerContext {
            project_id: "other-project".into(),
            ..a.clone()
        };
        let first = PreparedSend {
            canonical_id: Uuid::from_u128(1),
            public_id: Uuid::from_u128(2),
            stream_id: Uuid::from_u128(3),
            topic_id: Uuid::from_u128(4),
            body: PreparedSendBody::Markdown("**Привет**\n".into()),
        };
        let other = PreparedSend {
            public_id: Uuid::from_u128(5),
            stream_id: Uuid::from_u128(6),
            topic_id: Uuid::from_u128(7),
            body: PreparedSendBody::Markdown("Другая запись".into()),
            ..first.clone()
        };

        let storage = Storage::open(&path).unwrap();
        assert!(storage.save_prepared_send(&a, &first).unwrap());
        assert!(storage.save_prepared_send(&b, &other).unwrap());
        drop(storage);

        let storage = Storage::open(&path).unwrap();
        assert!(!storage.save_prepared_send(&a, &other).unwrap());
        assert_eq!(
            storage.pending_sends(&a).unwrap(),
            std::slice::from_ref(&first)
        );
        assert_eq!(
            storage.pending_sends(&b).unwrap(),
            std::slice::from_ref(&other)
        );

        apply_message(
            &storage,
            &a,
            SOURCE,
            cursor("epoch", 1),
            message("msg", "cache"),
        )
        .unwrap();
        storage.reset_source(&a, SOURCE).unwrap();
        assert_eq!(storage.cursor(&a, SOURCE).unwrap(), None);
        assert_eq!(storage.pending_sends(&a).unwrap(), [first]);
        assert_eq!(storage.pending_sends(&b).unwrap(), [other]);
    }

    /// Проверяет миграцию старой очереди, единственного победителя и восстановление после закрытия.
    #[test]
    fn first_send_claim_survives_reopen_and_preserves_legacy_pending() {
        use std::sync::Barrier;
        use uuid::Uuid;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.sqlite");
        let a = owner();
        let b = OwnerContext {
            project_id: "other-project".into(),
            ..a.clone()
        };
        let first = PreparedSend {
            canonical_id: Uuid::from_u128(1),
            public_id: Uuid::from_u128(2),
            stream_id: Uuid::from_u128(3),
            topic_id: Uuid::from_u128(4),
            body: PreparedSendBody::Markdown("**Первая отправка**".into()),
        };
        let other = PreparedSend {
            body: PreparedSendBody::Markdown("Другой владелец".into()),
            ..first.clone()
        };

        // Создаём файл со схемой и строками до появления закрепления.
        let legacy = Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE messenger_outbox (
                account_id TEXT NOT NULL, server TEXT NOT NULL, organization_id TEXT NOT NULL,
                project_id TEXT NOT NULL, user_id TEXT NOT NULL, canonical_id BLOB NOT NULL,
                public_id BLOB NOT NULL, stream_id BLOB NOT NULL, topic_id BLOB NOT NULL,
                markdown TEXT NOT NULL, state TEXT NOT NULL CHECK (state = 'pending'),
                PRIMARY KEY (account_id, server, organization_id, project_id, user_id, canonical_id)
            );",
            )
            .unwrap();
        for (owner, message) in [(&a, &first), (&b, &other)] {
            legacy.execute(
                "INSERT INTO messenger_outbox VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending')",
                params![
                    owner.account_id.0, owner.server, owner.organization_id, owner.project_id,
                    owner.user_id, message.canonical_id.as_bytes(), message.public_id.as_bytes(),
                    message.stream_id.as_bytes(), message.topic_id.as_bytes(), message.body.markdown().unwrap(),
                ],
            ).unwrap();
        }
        drop(legacy);

        let left = Storage::open(&path).unwrap();
        let right = Storage::open(&path).unwrap();
        assert_eq!(
            left.pending_sends(&a).unwrap(),
            std::slice::from_ref(&first)
        );
        assert!(left.claimed_sends(&a).unwrap().is_empty());
        let barrier = Barrier::new(2);
        let canonical_id = first.canonical_id;
        let snapshots = std::thread::scope(|scope| {
            let left = scope.spawn(|| {
                barrier.wait();
                left.claim_first_send(&a, canonical_id).unwrap()
            });
            let right = scope.spawn(|| {
                barrier.wait();
                right.claim_first_send(&a, canonical_id).unwrap()
            });
            [left.join().unwrap(), right.join().unwrap()]
        });
        assert_eq!(
            snapshots.into_iter().flatten().collect::<Vec<_>>(),
            std::slice::from_ref(&first)
        );
        drop((left, right));

        let reopened = Storage::open(&path).unwrap();
        assert!(reopened.pending_sends(&a).unwrap().is_empty());
        assert_eq!(reopened.claimed_sends(&a).unwrap(), [first]);
        assert_eq!(reopened.claim_first_send(&a, canonical_id).unwrap(), None);
        assert_eq!(
            reopened.pending_sends(&b).unwrap(),
            std::slice::from_ref(&other)
        );
        assert!(reopened.claimed_sends(&b).unwrap().is_empty());
        assert_eq!(
            reopened.claim_first_send(&b, canonical_id).unwrap(),
            Some(other)
        );
    }

    /// Проверяет оба порядка подтверждения, несовпадения и откат транзакции события.
    #[test]
    fn outbox_confirmation_is_atomic_and_preserves_newer_history() {
        use uuid::Uuid;
        let storage = Storage::in_memory().unwrap();
        let mut owner = owner();
        let author = Uuid::from_u128(10);
        owner.user_id = author.to_string();
        let entry = PreparedSend {
            canonical_id: Uuid::from_u128(1),
            public_id: Uuid::from_u128(2),
            stream_id: Uuid::from_u128(3),
            topic_id: Uuid::from_u128(4),
            body: PreparedSendBody::Markdown("sent".into()),
        };
        let response = HistoryMessage {
            starred: None,
            read: None,
            reactions: Vec::new(),
            id: entry.public_id,
            stream_id: entry.stream_id,
            topic_id: entry.topic_id,
            body: MessageBody::Markdown("sent".into()),
            metadata: HistoryMetadata {
                native_source: None,
                author_id: Some(author),
                created_at: HistoryTime::parse("2026-01-01T00:00:00Z").unwrap(),
                updated_at: None,
            },
        };
        let address = MessagePlacement {
            stream_id: entry.stream_id.to_string(),
            topic_id: entry.topic_id.to_string(),
        };
        let sent = message(&entry.public_id.to_string(), "sent");
        let create = |version| {
            storage.apply(
                &owner,
                SOURCE,
                &cursor("epoch", version),
                EventWrite {
                    message: Some(&sent),
                    placement: Some(&address),
                    metadata: Some(&response.metadata),
                    ..Default::default()
                },
            )
        };
        assert!(storage.save_prepared_send(&owner, &entry).unwrap());
        storage
            .claim_first_send(&owner, entry.canonical_id)
            .unwrap()
            .unwrap();
        let other_owner = OwnerContext {
            project_id: "other".into(),
            ..owner.clone()
        };
        assert!(!storage.confirm_http_send(&other_owner, &response).unwrap());
        let mut wrong = response.clone();
        wrong.id = Uuid::from_u128(19);
        assert!(!storage.confirm_http_send(&owner, &wrong).unwrap());
        wrong = response.clone();
        wrong.stream_id = Uuid::from_u128(18);
        assert!(!storage.confirm_http_send(&owner, &wrong).unwrap());
        wrong = response.clone();
        wrong.topic_id = Uuid::from_u128(20);
        assert!(!storage.confirm_http_send(&owner, &wrong).unwrap());
        wrong = response.clone();
        wrong.metadata.author_id = Some(Uuid::from_u128(21));
        assert!(!storage.confirm_http_send(&owner, &wrong).unwrap());
        wrong = response.clone();
        wrong.body = MessageBody::Encrypted {
            key_id: Uuid::from_u128(22),
            ciphertext: "YQ==".into(),
        };
        assert!(!storage.confirm_http_send(&owner, &wrong).unwrap());
        assert!(
            storage
                .message(&owner, &wrong.id.to_string())
                .unwrap()
                .is_none()
        );
        assert!(storage.confirm_http_send(&owner, &response).unwrap());
        assert!(storage.cursor(&owner, SOURCE).unwrap().is_none());
        assert!(storage.claimed_sends(&owner).unwrap().is_empty());
        create(1).unwrap();
        assert_eq!(
            storage.message(&owner, &sent.id).unwrap(),
            Some(sent.clone())
        );
        assert!(!storage.confirm_http_send(&owner, &response).unwrap());

        // Новая запись с тем же публичным UUID позволяет проверить событие первым и откат.
        let next = PreparedSend {
            canonical_id: Uuid::from_u128(11),
            ..entry.clone()
        };
        storage.save_prepared_send(&owner, &next).unwrap();
        storage
            .claim_first_send(&owner, next.canonical_id)
            .unwrap()
            .unwrap();
        storage
            .connection
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_confirmation_cursor BEFORE UPDATE ON sync_cursors
             BEGIN SELECT RAISE(ABORT, 'test cursor failure'); END",
            )
            .unwrap();
        assert!(create(2).is_err());
        assert_eq!(storage.claimed_sends(&owner).unwrap(), vec![next.clone()]);
        assert_eq!(
            storage.cursor(&owner, SOURCE).unwrap(),
            Some(cursor("epoch", 1))
        );
        storage
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_confirmation_cursor")
            .unwrap();
        create(2).unwrap();
        assert!(storage.claimed_sends(&owner).unwrap().is_empty());
        let edited = HistoryChange::Edit {
            starred: None,
            reactions: None,
            message: message(&sent.id, "edited"),
            placement: Some(address.clone()),
        };
        storage
            .apply(
                &owner,
                SOURCE,
                &cursor("epoch", 3),
                EventWrite {
                    history: Some(&edited),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!storage.confirm_http_send(&owner, &response).unwrap());
        assert_eq!(
            storage
                .message(&owner, &sent.id)
                .unwrap()
                .unwrap()
                .body
                .markdown(),
            Some("edited")
        );
        let removed = HistoryChange::RemoveMessage(sent.id.clone());
        storage
            .apply(
                &owner,
                SOURCE,
                &cursor("epoch", 4),
                EventWrite {
                    history: Some(&removed),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!storage.confirm_http_send(&owner, &response).unwrap());
        assert_eq!(storage.message(&owner, &sent.id).unwrap(), None);
    }

    /// Проверяет событие первым и запоздавший HTTP-ответ после правки и удаления.
    #[test]
    fn event_first_and_late_http_do_not_restore_old_messages() {
        use uuid::Uuid;
        let storage = Storage::in_memory().unwrap();
        let mut owner = owner();
        let author = Uuid::from_u128(10);
        owner.user_id = author.to_string();
        let entry = PreparedSend {
            canonical_id: Uuid::from_u128(1),
            public_id: Uuid::from_u128(2),
            stream_id: Uuid::from_u128(3),
            topic_id: Uuid::from_u128(4),
            body: PreparedSendBody::Markdown("sent".into()),
        };
        let response = HistoryMessage {
            starred: None,
            read: None,
            reactions: Vec::new(),
            id: entry.public_id,
            stream_id: entry.stream_id,
            topic_id: entry.topic_id,
            body: MessageBody::Markdown("sent".into()),
            metadata: HistoryMetadata {
                native_source: None,
                author_id: Some(author),
                created_at: HistoryTime::parse("2026-01-01T00:00:00Z").unwrap(),
                updated_at: None,
            },
        };
        let address = MessagePlacement {
            stream_id: entry.stream_id.to_string(),
            topic_id: entry.topic_id.to_string(),
        };
        let sent = message(&entry.public_id.to_string(), "sent");
        storage.save_prepared_send(&owner, &entry).unwrap();
        storage
            .claim_first_send(&owner, entry.canonical_id)
            .unwrap()
            .unwrap();
        storage
            .connection
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_first_cursor BEFORE INSERT ON sync_cursors
             BEGIN SELECT RAISE(ABORT, 'test cursor failure'); END",
            )
            .unwrap();
        assert!(
            storage
                .apply(
                    &owner,
                    SOURCE,
                    &cursor("epoch", 1),
                    EventWrite {
                        message: Some(&sent),
                        placement: Some(&address),
                        metadata: Some(&response.metadata),
                        ..Default::default()
                    }
                )
                .is_err()
        );
        assert_eq!(storage.message(&owner, &sent.id).unwrap(), None);
        assert_eq!(storage.claimed_sends(&owner).unwrap(), vec![entry.clone()]);
        assert_eq!(storage.cursor(&owner, SOURCE).unwrap(), None);
        storage
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_first_cursor")
            .unwrap();
        storage
            .apply(
                &owner,
                SOURCE,
                &cursor("epoch", 1),
                EventWrite {
                    message: Some(&sent),
                    placement: Some(&address),
                    metadata: Some(&response.metadata),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(storage.claimed_sends(&owner).unwrap().is_empty());
        assert!(!storage.confirm_http_send(&owner, &response).unwrap());
        assert_eq!(
            storage.message(&owner, &sent.id).unwrap(),
            Some(sent.clone())
        );

        let edit = HistoryChange::Edit {
            starred: None,
            reactions: None,
            message: message(&sent.id, "edited"),
            placement: Some(address),
        };
        storage
            .apply(
                &owner,
                SOURCE,
                &cursor("epoch", 2),
                EventWrite {
                    history: Some(&edit),
                    ..Default::default()
                },
            )
            .unwrap();
        let again = PreparedSend {
            canonical_id: Uuid::from_u128(11),
            ..entry.clone()
        };
        storage.save_prepared_send(&owner, &again).unwrap();
        storage
            .claim_first_send(&owner, again.canonical_id)
            .unwrap()
            .unwrap();
        assert!(storage.confirm_http_send(&owner, &response).unwrap());
        assert_eq!(
            storage
                .message(&owner, &sent.id)
                .unwrap()
                .unwrap()
                .body
                .markdown(),
            Some("edited")
        );
        let remove = HistoryChange::RemoveMessage(sent.id.clone());
        storage
            .apply(
                &owner,
                SOURCE,
                &cursor("epoch", 3),
                EventWrite {
                    history: Some(&remove),
                    ..Default::default()
                },
            )
            .unwrap();
        let third = PreparedSend {
            canonical_id: Uuid::from_u128(12),
            ..entry
        };
        storage.save_prepared_send(&owner, &third).unwrap();
        storage
            .claim_first_send(&owner, third.canonical_id)
            .unwrap()
            .unwrap();
        assert!(storage.confirm_http_send(&owner, &response).unwrap());
        assert_eq!(storage.message(&owner, &sent.id).unwrap(), None);
    }

    /// Проверяет, что повтор или смена журнала не повреждают сообщения и позицию.
    #[test]
    fn preserves_cursor_and_messages_on_duplicate_or_epoch_change() {
        let storage = Storage::in_memory().unwrap();
        let owner = owner();
        let first = message("first", "First");
        let position = cursor("epoch-a", 10);
        assert_eq!(
            apply_message(&storage, &owner, SOURCE, position.clone(), first.clone()).unwrap(),
            ApplyOutcome::Applied
        );
        assert_eq!(
            apply_message(
                &storage,
                &owner,
                SOURCE,
                position.clone(),
                message("second", "Duplicate")
            )
            .unwrap(),
            ApplyOutcome::Duplicate
        );
        assert!(matches!(
            apply_message(
                &storage,
                &owner,
                SOURCE,
                cursor("epoch-b", 11),
                message("third", "New epoch")
            ),
            Err(StorageError::EpochChanged)
        ));
        assert_eq!(storage.cursor(&owner, SOURCE).unwrap(), Some(position));
        assert_eq!(storage.message(&owner, "first").unwrap(), Some(first));
        assert_eq!(storage.message(&owner, "second").unwrap(), None);
        assert_eq!(storage.message(&owner, "third").unwrap(), None);
    }

    /// Проверяет, что сбой записи позиции отменяет запись сообщения и позволяет повторить событие.
    #[test]
    fn failed_cursor_write_rolls_back_message_and_allows_replay() {
        let storage = Storage::in_memory().unwrap();
        let owner = owner();
        let first = cursor("epoch", 1);
        let second = cursor("epoch", 2);
        apply_message(
            &storage,
            &owner,
            SOURCE,
            first.clone(),
            message("one", "One"),
        )
        .unwrap();
        storage
            .connection
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_cursor BEFORE UPDATE ON sync_cursors
                 BEGIN SELECT RAISE(ABORT, 'test cursor failure'); END",
            )
            .unwrap();

        let pending = message("two", "Two");
        assert!(matches!(
            apply_message(&storage, &owner, SOURCE, second.clone(), pending.clone()),
            Err(StorageError::Sqlite(_))
        ));
        assert_eq!(storage.cursor(&owner, SOURCE).unwrap(), Some(first));
        assert_eq!(storage.message(&owner, "two").unwrap(), None);

        storage
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_cursor")
            .unwrap();
        apply_message(&storage, &owner, SOURCE, second.clone(), pending.clone()).unwrap();
        assert_eq!(storage.cursor(&owner, SOURCE).unwrap(), Some(second));
        assert_eq!(storage.message(&owner, "two").unwrap(), Some(pending));
    }

    /// Проверяет границу 64-битного целого SQLite для номера позиции.
    #[test]
    fn accepts_bigint_max_and_rejects_out_of_range_cursor() {
        let storage = Storage::in_memory().unwrap();
        let owner = owner();
        let last = cursor("epoch", i64::MAX as u64);
        apply_message(
            &storage,
            &owner,
            SOURCE,
            last.clone(),
            message("last", "Last"),
        )
        .unwrap();
        assert!(matches!(
            apply_message(
                &storage,
                &owner,
                SOURCE,
                cursor("epoch", last.epoch_version + 1),
                message("overflow", "Overflow")
            ),
            Err(StorageError::CursorVersionOutOfRange)
        ));
        assert_eq!(storage.message(&owner, "overflow").unwrap(), None);
        assert_eq!(storage.cursor(&owner, SOURCE).unwrap(), Some(last));
    }

    /// Переносит старый резерв и не снимает новую попытку с тем же UUID черновика.
    #[test]
    fn mail_send_attempt_fences_late_cleanup_and_reopens_legacy_reservations() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mail.sqlite3");
        let owner = owner();
        let mailbox = Uuid::from_u128(1);
        let draft = Uuid::from_u128(2);
        {
            let connection = Connection::open(&path).unwrap();
            connection.execute_batch("CREATE TABLE mail_send_guards (owner TEXT NOT NULL, mailbox TEXT NOT NULL, draft TEXT NOT NULL, PRIMARY KEY (owner, mailbox, draft));").unwrap();
            connection
                .execute(
                    "INSERT INTO mail_send_guards VALUES (?1, ?2, ?3)",
                    rusqlite::params![
                        serde_json::to_string(&owner).unwrap(),
                        mailbox.to_string(),
                        draft.to_string()
                    ],
                )
                .unwrap();
        }
        let storage = Storage::open(&path).unwrap();
        let legacy_attempt = storage
            .mail_send_attempt(&owner, mailbox, draft)
            .unwrap()
            .unwrap();
        assert!(legacy_attempt.is_empty());
        storage
            .finish_mail_send_attempt(&owner, mailbox, draft, &legacy_attempt)
            .unwrap();
        assert!(storage.reserve_mail_send(&owner, mailbox, draft).unwrap());
        let current = storage
            .mail_send_attempt(&owner, mailbox, draft)
            .unwrap()
            .unwrap();
        storage
            .finish_mail_send_attempt(&owner, mailbox, draft, &legacy_attempt)
            .unwrap();
        assert_eq!(
            storage.mail_send_attempt(&owner, mailbox, draft).unwrap(),
            Some(current.clone())
        );
        storage
            .finish_mail_send_attempt(&owner, mailbox, draft, &current)
            .unwrap();
        assert!(!storage.mail_send_pending(&owner, mailbox, draft).unwrap());
    }
}
