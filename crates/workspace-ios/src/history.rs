//! Связывает экран личного чата или темы с историей и отправкой Core.
//! Здесь описаны снимки, подписка экрана и запросы к Core.

mod attachments;
mod drafts;
mod forward;
mod gallery;
mod message_actions;
pub(crate) mod preview_directory;
pub(crate) mod protected_chat;
mod reading;
mod received_attachments;
mod replies;
pub mod stickers;

use std::{
    collections::HashSet,
    fmt,
    sync::{Arc, Mutex},
    thread,
};

use futures::{StreamExt, lock::Mutex as AsyncMutex};
use tokio::{
    runtime::Builder,
    sync::{broadcast, mpsc, oneshot, watch},
};
use uuid::Uuid;
use workspace_core::{
    auth::Auth,
    context::{OwnerContext as CoreOwnerContext, SessionGeneration},
    messenger::{
        MessengerSource,
        encryption::{EncryptionActivation, EncryptionSession, MessageEncryption},
        folders::Folders,
        history::{MediaAccess, OpenHistoryError},
        message_actions::{history_delete_target, is_plain_edit_candidate},
        quote::{self, Block},
        references::media_references,
        send::CurrentPlainSendTarget,
    },
    notification_target::NotificationTarget,
    storage::{
        DeliveryStatus, HistoryEdge, HistoryMessage, HistoryScope, HistoryWindow, StorageError,
    },
    sync::{
        HistoryRevocation, PrepareSendError, Sync as CoreSync, SyncChange, SyncError, SyncUpdate,
    },
};

use crate::{folders::topic_visible, login::OwnerContext};

use attachments::AttachmentTransfer;
pub use attachments::{
    MobileAttachmentDimensions, MobileAttachmentError, MobileAttachmentUpload,
    MobileAttachmentUploadSnapshot, MobileAttachmentUploadStatus, mobile_attachment_max_bytes,
};
pub use drafts::{MobileTextDraft, MobileTextDraftVersion};
pub use forward::{MobileForwardCard, MobileForwardChat, MobileForwardTopic};
use gallery::GalleryRequest;
pub use gallery::{MobileFileGalleryItem, MobileFileGalleryPage};
use message_actions::MessageAction;
pub use message_actions::{MobileMessageReaction, MobileReactionToggle};
use reading::{ReadObservations, ReadRevalidation};
use received_attachments::OpenReceivedAttachment;
pub use received_attachments::{
    MobileReceivedAttachment, MobileReceivedAttachmentError, MobileReceivedAttachmentKind,
    MobileReceivedAttachmentLease,
};
pub use replies::MobileQuoteHeader;

/// Состояние открытия или повторного запроса истории.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileHistoryStatus {
    Loading,    // Открываем историю или повторяем запрос.
    Ready,      // Core подтвердил окно.
    Failed,     // Запрос можно повторить. Подтверждённые строки остаются видимы.
    AccessLost, // История больше недоступна, строки удалены из снимка.
}

/// Доступность более старых сообщений.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileHistoryOlder {
    Available, // Core сохранил маркер предыдущей страницы.
    Loading,   // Загружается предыдущая страница.
    End,       // Маркера для продолжения пока нет.
}

/// Направление сообщения относительно вошедшего пользователя.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileHistoryDirection {
    Incoming, // Автор другой или неизвестен.
    Outgoing, // UUID автора совпадает с UUID вошедшего пользователя.
}

/// Доступность ввода открытого текста для точного адреса подписки.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileComposerAvailability {
    Checking,        // Core ещё проверяет назначение.
    Ready,           // Core разрешил обычный текст для точной темы.
    Unavailable,     // Core не подтвердил обычную отправку.
    EncryptedReady,  // Core подтвердил защищённую отправку.
    EncryptedLocked, // Для защищённой отправки нужен доступный ключ.
}

/// Доставка обычной строки в списке сообщений.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileHistoryDelivery {
    Confirmed, // Строка подтверждена сервером.
    Waiting,   // Core записал снимок и ждёт возможности отправить его.
    Sending,   // Запрос выполняется.
    Unknown,   // Core проверяет исход уже начатой попытки.
    Blocked,   // Проверка доступа или формата остановила отправку до запроса.
    Rejected,  // Получен окончательный отказ.
}

impl From<DeliveryStatus> for MobileHistoryDelivery {
    /// Переводит статус очереди Core в статус строки для Swift.
    fn from(status: DeliveryStatus) -> Self {
        match status {
            DeliveryStatus::Waiting => Self::Waiting,
            DeliveryStatus::Sending => Self::Sending,
            DeliveryStatus::Unknown => Self::Unknown,
            DeliveryStatus::Blocked(_) => Self::Blocked,
            DeliveryStatus::Rejected(_) => Self::Rejected,
        }
    }
}

/// Один текстовый блок либо одна ссылка на цитату из видимого Markdown.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileQuoteBlock {
    pub text: Option<String>, // Текст между цитатами, если это текстовый блок.
    pub quote: Option<MobileQuoteHeader>, // Подпись и фрагмент ссылки, если это цитата.
}

/// Убирает ссылку при наличии карточки, иначе показывает подпись без служебного URN.
fn attachment_presentation(text: &str, attachments: &[MobileReceivedAttachment]) -> String {
    let mut result = String::new();
    let mut offset = 0;
    for reference in media_references(text) {
        result.push_str(&text[offset..reference.range.start]);
        if !attachments
            .iter()
            .any(|attachment| attachment.id == reference.file_id.to_string())
        {
            let label = reference
                .name
                .as_deref()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(&reference.label);
            if label.trim().is_empty() {
                result.push_str("File");
            } else {
                result.push_str(label);
            }
        }
        offset = reference.range.end;
    }
    result.push_str(&text[offset..]);
    result
}

/// Передаёт сложную последовательность только при нескольких самостоятельных цитатах.
fn multiple_quote_blocks(
    markdown: &str,
    attachments: &[MobileReceivedAttachment],
) -> Option<Vec<MobileQuoteBlock>> {
    let blocks = quote::blocks(markdown);
    if blocks
        .iter()
        .filter(|block| matches!(block, Block::Quote(_)))
        .count()
        < 2
    {
        return None;
    }
    Some(
        blocks
            .into_iter()
            .filter_map(|block| match block {
                Block::Text(text) => {
                    let text = attachment_presentation(text, attachments);
                    (!text.trim().is_empty()).then_some(MobileQuoteBlock {
                        text: Some(text),
                        quote: None,
                    })
                }
                Block::Quote(reference) => Some(MobileQuoteBlock {
                    text: None,
                    quote: Some(MobileQuoteHeader {
                        source_id: reference.message_id.to_string(),
                        author: reference.author,
                        fragment: reference.fragment,
                        answer: String::new(),
                    }),
                }),
            })
            .collect(),
    )
}

/// Обычное сообщение из истории или очереди отправки.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileHistoryRow {
    pub id: String,                                          // Публичный UUID сообщения.
    pub call_id: Option<String>,                             // UUID встречи для карточки звонка.
    pub protection: MobileMessageProtection,                 // Доступность защищённого тела.
    pub protection_key_id: Option<String>,                   // Точное поколение для запроса ключа.
    pub key_request_id: Option<String>, // UUID запроса для связи со служебным ответом.
    pub protection_topic_id: Option<String>, // Тема исходного сообщения.
    pub body: String,                   // Исходный текст для действий с сообщением.
    pub render_body: Option<String>,    // Текст для показа без ссылок, заменённых карточками.
    pub sent_at: String,                // Серверное время в UTC, пустая строка до подтверждения.
    pub delivery: MobileHistoryDelivery, // Текущее состояние доставки.
    pub direction: MobileHistoryDirection, // Сторона сообщения.
    pub received_attachments: Vec<MobileReceivedAttachment>, // Прямые вложения подтверждённой строки.
    pub reactions: Vec<MobileMessageReaction>, // Подтверждённые группы реакций этого входа.
    pub unread: bool, // Непрочитанная строка в формате, который Core может отметить.
    pub editable: bool, // Ядро подтвердило, что этот текст можно предложить для правки.
    pub deletable: bool, // Для подтверждённой строки можно предложить удаление.
    pub starred: Option<bool>, // Личная отметка, None если сервер не сообщил состояние.
    pub copy_link: bool, // Для обычной нативной строки доступна постоянная ссылка.
    pub forward_topic: Option<String>, // Тема оригинала, если Core поддерживает пересылку его тела.
    pub forward_author: Option<String>, // UUID автора для поиска подписи при пересылке.
    pub forward_card: Option<MobileForwardCard>, // Читаемая карточка пересылки для истории.
    pub reply_topic: Option<String>, // Подтверждённая тема непустого обычного сообщения.
    pub quote: Option<MobileQuoteHeader>, // Ведущая ссылка и отделённый от неё текст ответа.
    pub quote_blocks: Option<Vec<MobileQuoteBlock>>, // Несколько цитат и текст между ними в исходном порядке.
    pub updated_at: Option<String>, // Время последней правки. None, если сервер его не передал.
}

impl MobileHistoryRow {
    /// Создаёт строку опроса без действий редактирования текста.
    fn poll_row(row: &HistoryMessage, own_user: Option<uuid::Uuid>, body: String) -> Self {
        Self {
            id: row.id.to_string(),
            call_id: None,
            protection: MobileMessageProtection::Plain,
            protection_key_id: None,
            key_request_id: None,
            protection_topic_id: None,
            body,
            render_body: None,
            sent_at: row.metadata.created_at.as_str().to_owned(),
            delivery: MobileHistoryDelivery::Confirmed,
            direction: if own_user.is_some() && row.metadata.author_id == own_user {
                MobileHistoryDirection::Outgoing
            } else {
                MobileHistoryDirection::Incoming
            },
            reactions: Vec::new(),
            received_attachments: Vec::new(),
            unread: false,
            editable: false,
            deletable: false,
            starred: None,
            copy_link: false,
            forward_topic: None,
            forward_author: None,
            forward_card: None,
            reply_topic: None,
            quote: None,
            quote_blocks: None,
            updated_at: None,
        }
    }

    /// Преобразует серверное сообщение в видимую строку обычного текста.
    fn confirmed(row: &HistoryMessage, address: &Address) -> Option<Self> {
        let own_user = address.owner.user_id.parse().ok();
        let decrypted;
        let mut key_request_id = None;
        let (body, protection, protection_key_id, protection_topic_id) = match &row.body {
            workspace_core::storage::MessageBody::Call(_) => {
                ("", MobileMessageProtection::Plain, None, None)
            }
            workspace_core::storage::MessageBody::Markdown(body) => {
                (body.as_str(), MobileMessageProtection::Plain, None, None)
            }
            workspace_core::storage::MessageBody::Encrypted { key_id, ciphertext } => {
                let access = address.activation.as_ref().and_then(|activation| {
                    address
                        .encryption
                        .prepare(activation, row.stream_id, *key_id)
                        .ok()
                        .and_then(|prepared| {
                            address.encryption.accept(prepared.decrypt(ciphertext)).ok()
                        })
                });
                decrypted = access.and_then(|access| access.with_body(str::to_owned));
                let protection = if decrypted.is_some() {
                    MobileMessageProtection::Decrypted
                } else {
                    MobileMessageProtection::Locked
                };
                (
                    decrypted.as_deref().unwrap_or(""),
                    protection,
                    Some(key_id.to_string()),
                    Some(row.topic_id.to_string()),
                )
            }
            workspace_core::storage::MessageBody::KeyService { payload, .. } => {
                use workspace_core::storage::KeyServicePayload;
                let activation = address.activation.as_ref()?;
                let (status, key_id, text) = match payload {
                    KeyServicePayload::Request {
                        key_uuid,
                        device_id,
                        device_name,
                        ..
                    } => {
                        key_request_id = Some(row.id.to_string());
                        let status = if *device_id == activation.session().device_id.to_string() {
                            MobileMessageProtection::KeyRequested
                        } else {
                            MobileMessageProtection::KeyRequest
                        };
                        (status, *key_uuid, device_name.as_str())
                    }
                    KeyServicePayload::Grant { target, .. } => {
                        key_request_id = Some(target.request_message_uuid.to_string());
                        (MobileMessageProtection::KeyGranted, target.key_uuid, "")
                    }
                    KeyServicePayload::Reject(target) => {
                        key_request_id = Some(target.request_message_uuid.to_string());
                        (MobileMessageProtection::KeyRejected, target.key_uuid, "")
                    }
                    KeyServicePayload::Announced { key_uuid } => {
                        (MobileMessageProtection::KeyAnnounced, *key_uuid, "")
                    }
                };
                (
                    text,
                    status,
                    Some(key_id.to_string()),
                    Some(row.topic_id.to_string()),
                )
            }
            workspace_core::storage::MessageBody::Poll(payload) => {
                // Передаём исходное состояние опроса для отдельного отображения.
                let body = serde_json::to_string(payload).ok()?;
                return Some(Self::poll_row(row, own_user, body));
            }
        };
        // Защищённое тело показываем только в строке. Обычные действия могут сохранить его копию.
        if protection != MobileMessageProtection::Plain {
            return Some(Self {
                call_id: None,
                id: row.id.to_string(),
                protection,
                protection_key_id,
                key_request_id,
                protection_topic_id,
                body: body.to_owned(),
                render_body: None,
                sent_at: row.metadata.created_at.as_str().to_owned(),
                direction: if own_user.is_some() && row.metadata.author_id == own_user {
                    MobileHistoryDirection::Outgoing
                } else {
                    MobileHistoryDirection::Incoming
                },
                delivery: MobileHistoryDelivery::Confirmed,
                reactions: Vec::new(),
                received_attachments: Vec::new(),
                unread: false,
                editable: false,
                deletable: false,
                starred: None,
                copy_link: false,
                forward_topic: None,
                forward_author: None,
                forward_card: None,
                reply_topic: None,
                quote: None,
                quote_blocks: None,
                updated_at: None,
            });
        }
        let attachments = received_attachments::references(row, address);
        let native = row.metadata.native_source != Some(false);
        let quote = native
            .then(|| MobileQuoteHeader::from_markdown(body))
            .flatten();
        let render_body = native.then(|| {
            attachment_presentation(
                quote.as_ref().map_or(body, |quote| quote.answer.as_str()),
                &attachments,
            )
        });
        let quote_blocks = native
            .then(|| multiple_quote_blocks(body, &attachments))
            .flatten();
        Some(Self {
            call_id: match &row.body {
                workspace_core::storage::MessageBody::Call(id) => Some(id.to_string()),
                _ => None,
            },
            id: row.id.to_string(),
            protection,
            protection_key_id,
            key_request_id,
            protection_topic_id,
            body: body.to_owned(),
            render_body,
            sent_at: row.metadata.created_at.as_str().to_owned(),
            direction: if own_user.is_some() && row.metadata.author_id == own_user {
                MobileHistoryDirection::Outgoing
            } else {
                MobileHistoryDirection::Incoming
            },
            delivery: MobileHistoryDelivery::Confirmed,
            reactions: row
                .reactions
                .iter()
                .map(MobileMessageReaction::from)
                .collect(),
            received_attachments: attachments,
            unread: row.read == Some(false) && row.read_eligible(),
            editable: is_plain_edit_candidate(&address.owner, row),
            deletable: history_delete_target(&address.owner, address.scope, row).is_some(),
            starred: (row.metadata.native_source != Some(false))
                .then_some(row.starred.unwrap_or(false)),
            copy_link: row.metadata.native_source != Some(false)
                && workspace_core::messenger::references::message_permalink(&address.owner, row.id)
                    .is_some(),
            forward_topic: (row.metadata.native_source != Some(false)
                && workspace_core::messenger::forward::can_forward_markdown(body))
            .then(|| row.topic_id.to_string()),
            forward_author: row.metadata.author_id.map(|id| id.to_string()),
            forward_card: (row.metadata.native_source != Some(false))
                .then(|| MobileForwardCard::from_markdown(body))
                .flatten(),
            reply_topic: (row.metadata.native_source != Some(false) && !body.trim().is_empty())
                .then(|| row.topic_id.to_string()),
            quote,
            quote_blocks,
            updated_at: row
                .metadata
                .updated_at
                .as_ref()
                .map(|time| time.as_str().to_owned()),
        })
    }
}

/// Состояние тела сообщения без раскрытия ключей.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileMessageProtection {
    Plain,        // Обычное сообщение.
    Locked,       // Ключ или доступ к нему отсутствует.
    Decrypted,    // Core разрешил показать защищённое тело.
    KeyRequest,   // Запрос ключа другого устройства.
    KeyRequested, // Запрос локального устройства.
    KeyGranted,   // Сервер подтвердил выдачу.
    KeyRejected,  // Сервер подтвердил отказ.
    KeyAnnounced, // Сервер объявил новое поколение.
}

/// Разрешённые Core действия с запросом ключа.
#[derive(uniffi::Record)]
pub struct MobileKeyCapabilities {
    pub can_grant: bool,  // Можно выдать ключ.
    pub can_reject: bool, // Можно отклонить запрос.
}

/// Полное видимое состояние окна одного личного чата или темы.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileHistorySnapshot {
    pub owner: OwnerContext, // Аккаунт, организация и проект, которым принадлежит окно.
    pub generation: u64,     // Поколение подтверждённого входа.
    pub chat_id: String,     // UUID стрима разговора.
    pub topic_id: Option<String>, // Точная тема. None у истории личного чата.
    pub status: MobileHistoryStatus, // Состояние последнего запроса.
    pub reply_topic: Option<String>, // Тема, где ядро подтвердило отправку обычного ответа.
    pub composer: MobileComposerAvailability, // Разрешение Core на обычную отправку.
    pub protected_chat: Option<bool>, // Последний режим из каталога, только для показа панели.
    pub older: MobileHistoryOlder, // Доступность предыдущей страницы.
    pub older_revision: u64, // Непрозрачный отпечаток края предыдущей страницы.
    pub quick_reactions: Vec<String>, // Рейтинг реакций текущего входа.
    pub rows: Vec<MobileHistoryRow>, // Видимые сообщения в порядке от старых к новым.
    pub first_unread_position: Option<MobileFirstUnreadPosition>, // Цель прокрутки до подтверждения экраном.
}

/// Одноразовая цель прокрутки в опубликованном окне.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileFirstUnreadPosition {
    pub token: u64,         // Номер попытки, отличающий повторный переход к той же строке.
    pub message_id: String, // UUID проверенной непрочитанной строки.
}

/// Ошибка открытия подписки или постановки запроса в очередь.
#[derive(uniffi::Error, Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobileHistoryError {
    InvalidChat,             // В адресе разговора ожидался UUID.
    InvalidTopic,            // В адресе темы ожидался UUID.
    ConversationUnavailable, // Точной темы нет в доступном каталоге.
    SessionUnavailable,      // Владелец или поколение уже недоступны.
    WorkerUnavailable,       // Рабочий поток истории не запущен или завершился.
    Closed,                  // Профиль или подписка закрылся.
    InvalidMessage,          // Core отклонил текст до записи.
    OpenQuoteCodeFence,      // Закройте блок кода перед следующей цитатой.
    ComposerUnavailable,     // Точная цель или разрешённый формат изменились.
    QueueWriteFailed,        // Core не сохранил снимок отправки.
    DraftDestinationChanged, // Следующая запись черновика использует обновлённую тему.
    MessageUnavailable,      // Строка не подтверждена или больше не доступна по этому адресу.
    EditUnavailable,         // Core не подтвердил обычную правку выбранной строки.
    DeleteForbidden,         // Сервер отказал владельцу в удалении.
    StaleMessage,            // Редактор начал работу с уже заменённой версией.
    ActionBusy,              // Рабочий поток уже обрабатывает запрос.
    ActionFailed,            // Core не подтвердил действие.
    ActionUnconfirmed,       // Операция могла завершиться на сервере, нужна сверка.
}

impl fmt::Display for MobileHistoryError {
    /// Возвращает название причины без сетевых данных и содержимого сообщений.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for MobileHistoryError {}

/// Сервисы истории того же профиля, из которого работает каталог.
#[derive(Clone)]
pub(crate) struct HistoryServices {
    pub(crate) source: Arc<MessengerSource>, // Общий источник REST для каталога и истории.
    pub(crate) encryption: Arc<workspace_core::messenger::encryption::MessageEncryption>, // Ключи текущего профиля.
    pub(crate) device_id: Uuid,     // Постоянный идентификатор установки.
    pub(crate) sync: Arc<CoreSync>, // Тот же Auth и файл SQLite, что использует каталог.
    pub(crate) previews: Option<Arc<preview_directory::PreviewDirectory>>, // Каталог копий, если включён локальный кэш.
    pub(crate) read_executor: Option<tokio::runtime::Handle>, // Живёт вместе с профилем.
    pub(crate) folders: Folders, // Активный каталог и папки из того же файла SQLite.
}

/// Адрес одного подтверждённого входа и точной области истории.
struct Address {
    encryption: Arc<MessageEncryption>, // Общий менеджер ключей профиля.
    activation: Option<EncryptionActivation>, // Разрешение только на выбранный вход.
    owner: CoreOwnerContext,            // Полный контекст владельца из Auth.
    generation: SessionGeneration,      // Поколение на момент открытия.
    scope: HistoryScope,                // Личный чат или стрим с точной темой.
    expected_direct_topic: Option<Uuid>, // Тема упоминания, которую каталог должен подтверждать для лички.
    folders: Option<Folders>,            // Источник активного каталога для окна темы.
}

impl Address {
    /// Выполняет короткое действие, пока поколение владельца подтверждено.
    fn confirmed<T>(&self, auth: &Auth, action: impl FnOnce() -> T) -> Option<T> {
        auth.with_confirmed_generation(&self.owner, self.generation, action)
            .ok()
    }

    /// Проверяет, что точная тема остаётся видимой в активном каталоге.
    fn visible(&self, auth: &Auth) -> bool {
        self.folders.as_ref().is_none_or(|folders| {
            folders
                .snapshot(auth, &self.owner, self.generation)
                .is_ok_and(|snapshot| {
                    if let Some(expected) = self.expected_direct_topic {
                        snapshot.chats.iter().any(|chat| {
                            chat.direct
                                && chat.id == self.scope.stream_id
                                && chat.metadata.default_topic_id == Some(expected)
                        })
                    } else {
                        topic_visible(&snapshot, self.scope)
                    }
                })
        })
    }

    /// Сверяет, относится ли точное изменение Core к открытому окну.
    fn includes(&self, changed: HistoryScope) -> bool {
        self.scope.stream_id == changed.stream_id
            && (self.scope.topic_id.is_none() || self.scope.topic_id == changed.topic_id)
    }

    /// Сверяет владельца и вход событий и не пропускает события соседнего аккаунта.
    fn receives(&self, event: &SyncUpdate) -> bool {
        event.context == self.owner && event.generation == self.generation
    }

    /// Собирает начальный или пустой снимок, не раскрывая строки отозванного окна.
    fn snapshot(
        &self,
        status: MobileHistoryStatus,
        window: Option<&HistoryWindow>,
    ) -> MobileHistorySnapshot {
        let rows = window
            .into_iter()
            .flat_map(|window| &window.messages)
            .filter_map(|row| MobileHistoryRow::confirmed(row, self))
            .collect();
        MobileHistorySnapshot {
            quick_reactions: Vec::new(),
            owner: self.owner.clone().into(),
            generation: self.generation.0,
            chat_id: self.scope.stream_id.to_string(),
            topic_id: self.scope.topic_id.map(|id| id.to_string()),
            status,
            reply_topic: None,
            protected_chat: None,
            composer: if status == MobileHistoryStatus::Loading {
                MobileComposerAvailability::Checking
            } else {
                MobileComposerAvailability::Unavailable
            },
            older: if window.is_some_and(|window| matches!(window.older, HistoryEdge::More(_))) {
                MobileHistoryOlder::Available
            } else {
                MobileHistoryOlder::End
            },
            older_revision: {
                use std::hash::{Hash, Hasher};
                let mut hash = std::collections::hash_map::DefaultHasher::new();
                window.map(|window| window.id).hash(&mut hash);
                if let Some(window) = window {
                    if let HistoryEdge::More(marker) = &window.older {
                        marker.hash(&mut hash);
                    }
                }
                hash.finish()
            },
            rows,
            first_unread_position: None,
        }
    }
}

/// Команда экрана, которая запускается, только когда предыдущая операция закончилась.
enum Command {
    Older, // Загрузить предыдущую страницу текущего окна.
    Retry, // Повторить последнее действие после ошибки.
    FirstUnread(oneshot::Sender<Result<Option<String>, MobileHistoryError>>), // Найти подтверждённую непрочитанную строку.
    OpenPosition(
        Option<Uuid>,
        Option<String>, // Подтверждённое сообщение с цитатой при переходе к оригиналу.
        oneshot::Sender<Result<Option<String>, MobileHistoryError>>,
    ), // Открыть сообщение по UUID или первое непрочитанное.
    ConfirmFirstUnread(u64, bool, oneshot::Sender<()>), // Экран подтвердил позицию или отменил переход.
}

/// Одна отправка с уже подтверждённой темой и политикой на момент нажатия.
struct SendText {
    target: CurrentPlainSendTarget, // Замороженный адрес и формат назначения.
    markdown: String,               // Текст редактора для записи в очередь Core.
    draft: Option<workspace_core::storage::DraftVersion>, // Локальная версия принятого текста.
    reply_source: Option<Uuid>,     // Оригинал целого обычного ответа.
    attachment: Vec<Arc<AttachmentTransfer>>, // Временная квитанция, пока очередь не приняла файл.
    reply: oneshot::Sender<Result<String, MobileHistoryError>>, // UUID после сохранения.
}

/// Данные редактора, согласованные с состоянием окна и его закрытием.
#[derive(Default)]
struct Composer {
    target: Option<CurrentPlainSendTarget>, // Разрешение Core на ввод в текущем окне.
    encrypted_topic: Option<Uuid>,          // Тема защищённой отправки, подтверждённая Core.
    cached_draft_denied: bool,              // Сервер отказал, локального каталога недостаточно.
    closed: bool,                           // Окно закрылось. Новая запись в очередь запрещена.
}

/// Состояние чтения, которое не позволяет двум next получить один снимок.
struct Reader {
    snapshots: watch::Receiver<MobileHistorySnapshot>, // Последнее состояние экрана.
    first: bool,                                       // Начальный снимок ещё не отдан.
    terminal: bool,                                    // Уведомление об отзыве уже отдано.
}

/// Подписка экрана на историю конкретного владельца, поколения и чата.
#[derive(uniffi::Object)]
pub struct MobileHistorySubscription {
    prepared_poll: AsyncMutex<Option<workspace_core::messenger::send::PreparedPoll>>, // Снимок для безопасного повтора.
    video_settings: Arc<tokio::sync::OnceCell<workspace_core::messenger::calls::JitsiSettings>>, // Настройки Jitsi текущего окна.
    auth: Auth,                // Подтверждает актуальность снимка перед передачей.
    address: Arc<Address>,     // Неизменный адрес этой подписки.
    services: HistoryServices, // Сервисы исходного профиля для загрузки файла.
    snapshots: watch::Receiver<MobileHistorySnapshot>, // Последнее состояние для постановки команд.
    reader: AsyncMutex<Reader>, // Последовательное чтение полных снимков.
    commands: Mutex<Option<mpsc::Sender<Command>>>, // None после закрытия подписки.
    sends: mpsc::Sender<SendText>, // Передаёт текст в рабочий поток.
    gallery: mpsc::Sender<GalleryRequest>, // Передаёт запросы галереи.
    gallery_epoch: watch::Receiver<u64>, // Поколение списка для отзыва превью.
    previews: mpsc::Sender<OpenReceivedAttachment>, // Запрашивает допуск к вложению текущего окна.
    actions: mpsc::Sender<MessageAction>, // Передаёт действие над подтверждённой строкой.
    forwarding: Arc<tokio::sync::Semaphore>, // Не допускает две пересылки из одного окна сразу.
    composer: Arc<Mutex<Composer>>, // Согласует снимок назначения, отправку и закрытие.
    busy: Arc<Mutex<bool>>,    // Одна операция за раз, включая открытие.
    visible_rows: watch::Sender<Option<HashSet<Uuid>>>, // None, пока экран неактивен.
    foreground: watch::Sender<()>, // Просит сверить открытое окно после возврата приложения.
    close: watch::Sender<bool>, // Будит рабочий поток и ожидающий next.
}

impl MobileHistorySubscription {
    /// Находит адрес запроса только в подтверждённом снимке этого окна.
    fn key_target(
        &self,
        message_id: &str,
        protection: MobileMessageProtection,
    ) -> Result<
        (
            EncryptionActivation,
            workspace_core::messenger::encryption::key_exchange::KeyRequestTarget,
            Uuid,
        ),
        MobileHistoryError,
    > {
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if *self.close.borrow() || !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let activation = self
            .address
            .activation
            .clone()
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.encryption.is_active(&activation) {
            return Err(MobileHistoryError::SessionUnavailable);
        }
        let snapshots = self.snapshots.borrow();
        let row = snapshots
            .rows
            .iter()
            .find(|row| row.id == message_id && row.protection == protection)
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let key_id = row
            .protection_key_id
            .as_deref()
            .and_then(|id| id.parse().ok())
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let topic_id = row
            .protection_topic_id
            .as_deref()
            .and_then(|id| id.parse().ok())
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let id = row
            .id
            .parse()
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
        Ok((
            activation,
            workspace_core::messenger::encryption::key_exchange::KeyRequestTarget {
                stream_id: self.address.scope.stream_id,
                topic_id,
                key_id,
            },
            id,
        ))
    }

    /// Привязывает историю к подтверждённому входу и запускает первый запрос.
    pub(crate) fn open(
        auth: &Auth,
        services: HistoryServices,
        owner: CoreOwnerContext,
        generation: SessionGeneration,
        stream_id: &str,
        topic_id: Option<&str>,
        expected_direct_topic: Option<&str>,
    ) -> Result<Self, MobileHistoryError> {
        let scope = HistoryScope {
            stream_id: stream_id
                .parse()
                .map_err(|_| MobileHistoryError::InvalidChat)?,
            topic_id: topic_id
                .map(str::parse)
                .transpose()
                .map_err(|_| MobileHistoryError::InvalidTopic)?,
        };
        let expected_direct_topic = expected_direct_topic
            .map(str::parse)
            .transpose()
            .map_err(|_| MobileHistoryError::InvalidTopic)?;
        let activation = auth
            .preferred_account()
            .ok()
            .flatten()
            .filter(|id| id == &owner.account_id)
            .and_then(|_| {
                auth.with_confirmed_generation(&owner, generation, || {
                    services.encryption.select_session(Some(EncryptionSession {
                        owner: owner.clone(),
                        generation,
                        device_id: services.device_id,
                    }))
                })
                .ok()
                .flatten()
            });
        let address = Arc::new(Address {
            encryption: services.encryption.clone(),
            activation,
            owner,
            generation,
            scope,
            folders: (scope.topic_id.is_some() || expected_direct_topic.is_some())
                .then(|| services.folders.clone()),
            expected_direct_topic,
        });
        address
            .confirmed(auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
        let (updates, snapshots) =
            watch::channel(address.snapshot(MobileHistoryStatus::Loading, None));
        let (commands, requests) = mpsc::channel(1);
        let (sends, send_requests) = mpsc::channel(1);
        let (gallery, gallery_requests) = mpsc::channel(1);
        let (gallery_epoch, gallery_epoch_rx) = watch::channel(0);
        let (actions, action_requests) = mpsc::channel(1);
        let (previews, preview_requests) = mpsc::channel(1);
        let (close, closed) = watch::channel(false);
        let (foreground, resume) = watch::channel(());
        let (visible_rows, visibility) = watch::channel(None);
        let composer = Arc::new(Mutex::new(Composer::default()));
        let busy = Arc::new(Mutex::new(true));
        let worker = Worker {
            auth: auth.clone(),
            address: Arc::clone(&address),
            services: services.clone(),
            updates,
            busy: Arc::clone(&busy),
            window: None,
            protected_chat: None,
            first_unread_position: None,
            previous_first_unread_window: None,
            next_position_token: 0,
            awaiting_fresh_visibility: false,
            media_access: None,
            gallery_cursor: None,
            gallery_started: false,
            gallery_items: std::collections::HashMap::new(),
            gallery_epoch,
            composer: Arc::clone(&composer),
            known_outgoing: HashSet::new(),
            visibility,
            resume,
            read_closed: closed.clone(),
            reads: ReadObservations::default(),
            read_revalidation: ReadRevalidation::default(),
        };
        thread::Builder::new()
            .name("mobile-history".into())
            .spawn(move || {
                runtime.block_on(worker.run(
                    requests,
                    send_requests,
                    action_requests,
                    preview_requests,
                    gallery_requests,
                    closed,
                ));
                runtime.shutdown_background();
            })
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
        Ok(Self {
            prepared_poll: AsyncMutex::new(None),
            video_settings: Arc::new(tokio::sync::OnceCell::new()),
            auth: auth.clone(),
            address,
            services,
            reader: AsyncMutex::new(Reader {
                snapshots: snapshots.clone(),
                first: true,
                terminal: false,
            }),
            snapshots,
            commands: Mutex::new(Some(commands)),
            sends,
            gallery,
            gallery_epoch: gallery_epoch_rx,
            actions,
            forwarding: Arc::new(tokio::sync::Semaphore::new(1)),
            previews,
            composer,
            busy,
            visible_rows,
            foreground,
            close,
        })
    }

    /// Просит сверить историю только у окна выбранного входа. Закрытое окно не просыпается.
    pub(crate) fn resume_for(&self, owner: &CoreOwnerContext, generation: SessionGeneration) {
        if &self.address.owner == owner && self.address.generation == generation {
            let _ = self.foreground.send(());
        }
    }

    /// Ставит команду в очередь, если экран может выполнить её в текущем состоянии.
    fn enqueue(&self, command: Command) -> Result<(), MobileHistoryError> {
        let commands = self.commands.lock().unwrap();
        let commands = commands.as_ref().ok_or(MobileHistoryError::Closed)?;
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let mut busy = self.busy.lock().unwrap();
        if *busy {
            return Ok(());
        }
        let snapshot = self.snapshots.borrow();
        let allowed = match &command {
            Command::Older => {
                snapshot.status == MobileHistoryStatus::Ready
                    && snapshot.older == MobileHistoryOlder::Available
            }
            Command::Retry => snapshot.status == MobileHistoryStatus::Failed,
            Command::FirstUnread(_)
            | Command::OpenPosition(_, _, _)
            | Command::ConfirmFirstUnread(_, _, _) => false,
        };
        if allowed {
            commands
                .try_send(command)
                .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
            *busy = true;
        }
        Ok(())
    }

    /// Принимает действия только для строк уже подтверждённого снимка открытого экрана.
    async fn request_message_action<T>(
        &self,
        id: &str,
        build: impl FnOnce(oneshot::Sender<Result<T, MobileHistoryError>>) -> MessageAction,
    ) -> Result<T, MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        {
            let snapshot = self.snapshots.borrow();
            if snapshot.status != MobileHistoryStatus::Ready
                || !snapshot
                    .rows
                    .iter()
                    .any(|row| row.id == id && row.delivery == MobileHistoryDelivery::Confirmed)
            {
                return Err(MobileHistoryError::MessageUnavailable);
            }
        }
        self.queue_message_action(build).await
    }

    /// Исполняет действие через рабочий поток с Tokio и возвращает точный результат.
    async fn queue_message_action<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<Result<T, MobileHistoryError>>) -> MessageAction,
    ) -> Result<T, MobileHistoryError> {
        let (reply, result) = oneshot::channel();
        self.actions
            .try_send(build(reply))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => MobileHistoryError::ActionBusy,
                mpsc::error::TrySendError::Closed(_) => MobileHistoryError::ConversationUnavailable,
            })?;
        result.await.unwrap_or_else(|_| {
            Err(if *self.close.borrow() {
                MobileHistoryError::Closed
            } else if self.address.confirmed(&self.auth, || ()).is_none() {
                MobileHistoryError::SessionUnavailable
            } else {
                MobileHistoryError::ConversationUnavailable
            })
        })
    }
    /// Передаёт текст и, если есть, подтверждённый файл в общую очередь истории.
    async fn request_send(
        &self,
        markdown: String,
        attachment: Vec<Arc<AttachmentTransfer>>,
        draft: Option<MobileTextDraftVersion>,
        reply_source: Option<Uuid>,
    ) -> Result<String, MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let (reply, result) = oneshot::channel();
        {
            let composer = self.composer.lock().unwrap();
            if composer.closed {
                return Err(MobileHistoryError::Closed);
            }
            let target = composer
                .target
                .clone()
                .ok_or(MobileHistoryError::ComposerUnavailable)?;
            self.sends
                .try_send(SendText {
                    target,
                    markdown,
                    attachment,
                    draft: draft.map(TryInto::try_into).transpose()?,
                    reply_source,
                    reply,
                })
                .map_err(|_| MobileHistoryError::ComposerUnavailable)?;
        }
        result.await.unwrap_or_else(|_| {
            Err(if *self.close.borrow() {
                MobileHistoryError::Closed
            } else if self.address.confirmed(&self.auth, || ()).is_none() {
                MobileHistoryError::SessionUnavailable
            } else {
                MobileHistoryError::ConversationUnavailable
            })
        })
    }

    /// Отправляет адрес цели действующей подписке и ждёт публикации позиции.
    async fn open_position(
        &self,
        id: Option<Uuid>,
        quoted_id: Option<String>,
    ) -> Result<Option<String>, MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let (reply, result) = oneshot::channel();
        {
            let commands = self.commands.lock().unwrap();
            let commands = commands.as_ref().ok_or(MobileHistoryError::Closed)?;
            commands
                .try_send(Command::OpenPosition(id, quoted_id, reply))
                .map_err(|error| match error {
                    mpsc::error::TrySendError::Full(_) => MobileHistoryError::ActionBusy,
                    mpsc::error::TrySendError::Closed(_) => MobileHistoryError::WorkerUnavailable,
                })?;
        }
        result.await.unwrap_or(Err(MobileHistoryError::Closed))
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Читает публичное имя участника реакции только для открытой истории.
    pub async fn reaction_participant_name(&self, user_id: String) -> Option<String> {
        let id = user_id.parse::<Uuid>().ok()?;
        if *self.close.borrow()
            || !self.snapshots.borrow().rows.iter().any(|row| {
                row.forward_author.as_ref() == Some(&user_id)
                    && row.direction == MobileHistoryDirection::Incoming
                    || row.reactions.iter().any(|reaction| {
                        reaction
                            .users
                            .as_ref()
                            .is_some_and(|users| users.contains(&user_id))
                    })
            })
        {
            return None;
        }
        let profile = self
            .services
            .source
            .reference_user_profile(
                &self.services.sync,
                &self.address.owner,
                self.address.generation,
                id,
            )
            .await
            .ok()
            .flatten()?;
        if *self.close.borrow() {
            return None;
        }
        self.address
            .confirmed(&self.auth, || profile.display_name)
            .filter(|name| !name.trim().is_empty())
    }

    /// Загружает сведения и разрешения защищённого чата.
    pub async fn protected_chat_info(
        &self,
    ) -> Result<protected_chat::MobileProtectedChatInfo, MobileHistoryError> {
        protected_chat::info(self).await
    }

    /// Выдаёт или отклоняет выбранные запросы с отдельным результатом каждого.
    pub async fn respond_protected_requests(
        &self,
        ids: Vec<String>,
        grant: bool,
    ) -> Result<Vec<bool>, MobileHistoryError> {
        protected_chat::respond(self, ids, grant).await
    }

    /// Меняет поколение после подтверждения ожидаемого ключа.
    pub async fn rotate_protected_key(&self, expected: String) -> Result<(), MobileHistoryError> {
        protected_chat::rotate(self, expected).await
    }

    /// Удаляет локальный ключ выбранного чата.
    pub async fn remove_protected_key(&self, id: String) -> Result<(), MobileHistoryError> {
        protected_chat::remove(self, id).await
    }

    /// Запрашивает текущее поколение защищённого чата.
    pub async fn request_current_protected_key(&self) -> Result<(), MobileHistoryError> {
        protected_chat::request_current(self).await
    }

    /// Проверяет доступные действия для запроса ключа в текущем окне.
    pub async fn key_request_capabilities(
        &self,
        message_id: String,
    ) -> Result<MobileKeyCapabilities, MobileHistoryError> {
        use workspace_core::messenger::encryption::key_exchange::KeyExchange;
        let (activation, target, id) =
            self.key_target(&message_id, MobileMessageProtection::KeyRequest)?;
        let exchange = KeyExchange::new(
            self.services.source.clone(),
            self.services.sync.clone(),
            self.services.encryption.clone(),
        );
        let executor = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        let caps = executor
            .spawn(async move {
                exchange
                    .key_reply_capabilities(&activation, target, id)
                    .await
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
        Ok(MobileKeyCapabilities {
            can_grant: caps.can_grant,
            can_reject: caps.can_reject,
        })
    }

    /// Публикует запрос точного отсутствующего ключа через Core.
    pub async fn request_key(&self, message_id: String) -> Result<(), MobileHistoryError> {
        use workspace_core::messenger::encryption::key_exchange::KeyExchange;
        let (activation, target, _) =
            self.key_target(&message_id, MobileMessageProtection::Locked)?;
        let exchange = KeyExchange::new(
            self.services.source.clone(),
            self.services.sync.clone(),
            self.services.encryption.clone(),
        );
        let executor = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        executor
            .spawn(async move {
                exchange
                    .request_key(&activation, target, "Workspace iOS")
                    .await
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
            .map(|_| ())
            .map_err(|_| MobileHistoryError::MessageUnavailable)
    }

    /// Отвечает на подтверждённый запрос. Core повторно проверяет права и устройство.
    pub async fn respond_to_key_request(
        &self,
        message_id: String,
        grant: bool,
    ) -> Result<(), MobileHistoryError> {
        use workspace_core::messenger::encryption::key_exchange::{KeyExchange, KeyRequestOutcome};
        let (activation, target, id) =
            self.key_target(&message_id, MobileMessageProtection::KeyRequest)?;
        let exchange = KeyExchange::new(
            self.services.source.clone(),
            self.services.sync.clone(),
            self.services.encryption.clone(),
        );
        let outcome = if grant {
            KeyRequestOutcome::Granted
        } else {
            KeyRequestOutcome::Rejected
        };
        let executor = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        executor
            .spawn(async move {
                exchange
                    .respond_to_key_request(&activation, target, id, outcome)
                    .await
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
            .map(|_| ())
            .map_err(|_| MobileHistoryError::MessageUnavailable)
    }

    /// Ждёт новый снимок. После отзыва передаёт пустое состояние, после закрытия возвращает None.
    pub async fn next(&self) -> Option<MobileHistorySnapshot> {
        let mut closed = self.close.subscribe();
        let mut reader = self.reader.lock().await;
        if reader.terminal || *closed.borrow() {
            return None;
        }
        if !reader.first {
            tokio::select! {
                biased;
                _ = closed.changed() => return None,
                changed = reader.snapshots.changed() => { changed.ok()?; }
            }
        }
        if *closed.borrow() {
            return None;
        }
        reader.first = false;
        let snapshot = self
            .address
            .activation
            .as_ref()
            .is_none_or(|activation| self.address.encryption.is_active(activation))
            .then_some(())
            .and_then(|_| self.address.visible(&self.auth).then_some(()))
            .map(|_| {
                self.address
                    .confirmed(&self.auth, || reader.snapshots.borrow_and_update().clone())
            })
            .flatten()
            .unwrap_or_else(|| self.address.snapshot(MobileHistoryStatus::AccessLost, None));
        reader.terminal = snapshot.status == MobileHistoryStatus::AccessLost;
        Some(snapshot)
    }

    /// Запрашивает предыдущую страницу, если Core сохранил её маркер.
    pub fn load_older(&self) -> Result<(), MobileHistoryError> {
        self.enqueue(Command::Older)
    }

    /// Повторяет открытие или предыдущую страницу после сбоя.
    pub fn retry(&self) -> Result<(), MobileHistoryError> {
        self.enqueue(Command::Retry)
    }

    /// Находит подтверждённую непрочитанную строку, сохраняя видимое окно.
    pub async fn first_unread_anchor(&self) -> Result<Option<String>, MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let (reply, result) = oneshot::channel();
        {
            let commands = self.commands.lock().unwrap();
            let commands = commands.as_ref().ok_or(MobileHistoryError::Closed)?;
            commands
                .try_send(Command::FirstUnread(reply))
                .map_err(|error| match error {
                    mpsc::error::TrySendError::Full(_) => MobileHistoryError::ActionBusy,
                    mpsc::error::TrySendError::Closed(_) => MobileHistoryError::WorkerUnavailable,
                })?;
        }
        result.await.unwrap_or(Err(MobileHistoryError::Closed))
    }

    /// Открывает проверенное окно и публикует цель прокрутки вместе со строками.
    pub async fn open_first_unread(&self) -> Result<Option<String>, MobileHistoryError> {
        self.open_position(None, None).await
    }

    /// Открывает проверенное окно вокруг сообщения из списка упоминаний.
    pub async fn open_mention_position(
        &self,
        message_id: String,
    ) -> Result<Option<String>, MobileHistoryError> {
        let id =
            Uuid::parse_str(&message_id).map_err(|_| MobileHistoryError::MessageUnavailable)?;
        self.open_position(Some(id), None).await
    }

    /// Открывает окно только для оригинала подтверждённой цитаты текущего разговора.
    pub async fn open_quote_position(
        &self,
        source_id: String,
        quoted_id: String,
    ) -> Result<Option<String>, MobileHistoryError> {
        let id = Uuid::parse_str(&source_id).map_err(|_| MobileHistoryError::MessageUnavailable)?;
        self.open_position(Some(id), Some(quoted_id)).await
    }

    /// Подтверждает установленную позицию; после этого экран должен передать новый видимый кадр.
    pub async fn confirm_first_unread_position(
        &self,
        token: u64,
    ) -> Result<(), MobileHistoryError> {
        self.finish_first_unread_position(token, false).await
    }

    /// Возвращает прежнее окно, если экран не смог установить позицию перехода.
    pub async fn cancel_first_unread_position(&self, token: u64) -> Result<(), MobileHistoryError> {
        self.finish_first_unread_position(token, true).await
    }

    /// Завершает точный переход и ждёт обработки команды рабочим потоком.
    async fn finish_first_unread_position(
        &self,
        token: u64,
        cancel: bool,
    ) -> Result<(), MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let (reply, result) = oneshot::channel();
        {
            let commands = self.commands.lock().unwrap();
            commands
                .as_ref()
                .ok_or(MobileHistoryError::Closed)?
                .try_send(Command::ConfirmFirstUnread(token, cancel, reply))
                .map_err(|error| match error {
                    mpsc::error::TrySendError::Full(_) => MobileHistoryError::ActionBusy,
                    mpsc::error::TrySendError::Closed(_) => MobileHistoryError::WorkerUnavailable,
                })?;
        }
        result.await.map_err(|_| MobileHistoryError::Closed)
    }

    /// Передаёт UUID видимых строк. None отзывает отчёт при уходе с экрана.
    pub fn report_visible_rows(&self, message_ids: Option<Vec<String>>) {
        if *self.close.borrow() {
            return;
        }
        self.visible_rows.send_replace(
            message_ids.map(|ids| ids.into_iter().filter_map(|id| id.parse().ok()).collect()),
        );
    }

    /// Возвращает строки приглашений, распознанные по настройкам организации.
    pub async fn video_call_ids(&self) -> Result<Vec<String>, MobileHistoryError> {
        if self.address.scope.topic_id.is_some() || *self.close.borrow() {
            return Ok(Vec::new());
        }
        let executor = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        let services = self.services.clone();
        let address = Arc::clone(&self.address);
        let settings = Arc::clone(&self.video_settings);
        executor
            .spawn(async move {
                settings
                    .get_or_try_init(|| {
                        services.source.jitsi_settings(
                            &services.sync,
                            &address.owner,
                            address.generation,
                        )
                    })
                    .await
                    .map(|_| ())
                    .map_err(|_| MobileHistoryError::ConversationUnavailable)
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)??;
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        let Some(settings) = self.video_settings.get() else {
            return Ok(Vec::new());
        };
        Ok(self
            .snapshots
            .borrow()
            .rows
            .iter()
            .filter(|row| {
                row.delivery == MobileHistoryDelivery::Confirmed
                    && row.protection == MobileMessageProtection::Plain
                    && settings.recognize_invitation(&row.body).is_some()
            })
            .map(|row| row.id.clone())
            .collect())
    }

    /// Проверяет приглашение из подтверждённой строки перед входом.
    pub async fn join_video_call(&self, message_id: String) -> Result<String, MobileHistoryError> {
        if self.address.scope.topic_id.is_some() {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        self.request_message_action(&message_id, |reply| MessageAction::JoinCall {
            message_id: message_id.clone(),
            reply,
        })
        .await
    }

    /// Отправляет приглашение личного звонка и возвращает подтверждённый адрес.
    pub async fn start_video_call(&self) -> Result<String, MobileHistoryError> {
        if *self.close.borrow()
            || self.address.scope.topic_id.is_some()
            || self.composer.lock().unwrap().encrypted_topic.is_some()
        {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let executor = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        let services = self.services.clone();
        let address = Arc::clone(&self.address);
        let auth = self.auth.clone();
        let result = executor
            .spawn(async move {
                let topic = services
                    .source
                    .resolve_direct_send(
                        &services.sync,
                        &address.owner,
                        address.generation,
                        address.scope.stream_id,
                    )
                    .await
                    .map_err(|_| MobileHistoryError::ConversationUnavailable)?;
                let call = services
                    .source
                    .send_jitsi_invitation(
                        &services.sync,
                        &address.owner,
                        address.generation,
                        address.scope,
                        topic,
                    )
                    .await
                    .map_err(|_| MobileHistoryError::QueueWriteFailed)?;
                call.with_url(|url| url.to_owned())
                    .ok_or(MobileHistoryError::SessionUnavailable)
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
        if *self.close.borrow() || self.address.confirmed(&auth, || ()).is_none() {
            return Err(MobileHistoryError::SessionUnavailable);
        }
        result
    }

    /// Фиксирует текст для проверенной темы. Возвращает публичный UUID после записи Core.
    /// Проверяет разрешение текущего окна на создание опроса.
    pub fn poll_available(&self) -> bool {
        self.address.confirmed(&self.auth, || ()).is_some()
            && self.address.visible(&self.auth)
            && self
                .composer
                .lock()
                .unwrap()
                .target
                .as_ref()
                .is_some_and(|target| target.poll_allowed())
    }

    /// Отправляет простой опрос с сохранением UUID при повторе.
    pub async fn send_poll(
        &self,
        question: String,
        options: Vec<String>,
    ) -> Result<String, MobileHistoryError> {
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let scope = self.address.scope;
        let topic = scope.topic_id.ok_or(MobileHistoryError::InvalidMessage)?;
        let labels: Vec<&str> = options.iter().map(String::as_str).collect();
        let mut saved = self.prepared_poll.lock().await;
        if saved
            .as_ref()
            .is_some_and(|poll| !poll.matches_form(&question, &labels))
        {
            return Err(MobileHistoryError::QueueWriteFailed);
        }
        if saved.is_none() {
            *saved = Some(
                workspace_core::messenger::send::PreparedPoll::simple(
                    self.address.owner.clone(),
                    self.address.generation,
                    scope.stream_id,
                    topic,
                    &question,
                    &labels,
                )
                .ok_or(MobileHistoryError::InvalidMessage)?,
            );
        }
        let poll = saved.as_ref().ok_or(MobileHistoryError::InvalidMessage)?;
        let owner = self.address.owner.clone();
        let generation = self.address.generation;
        // Снимок остаётся в подписке до подтверждения сервера.
        let executor = self
            .services
            .read_executor
            .as_ref()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        let services = self.services.clone();
        let poll = poll.clone();
        let result = executor
            .spawn(async move {
                services
                    .source
                    .post_prepared_poll(&services.sync, &owner, generation, &poll)
                    .await
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
        if let Err(error) = result {
            if !matches!(error, workspace_core::messenger::send::SendError::Unknown) {
                *saved = None;
            }
            return Err(MobileHistoryError::QueueWriteFailed);
        }
        *saved = None;
        self.foreground.send_replace(());
        Ok(result.unwrap().id.to_string())
    }

    pub async fn send_text(&self, markdown: String) -> Result<String, MobileHistoryError> {
        if markdown.trim().is_empty() {
            return Err(MobileHistoryError::InvalidMessage);
        }
        let encrypted_topic = self.composer.lock().unwrap().encrypted_topic;
        if let Some(topic) = encrypted_topic {
            let activation = self
                .address
                .activation
                .as_ref()
                .ok_or(MobileHistoryError::ComposerUnavailable)?;
            self.address
                .confirmed(&self.auth, || ())
                .ok_or(MobileHistoryError::SessionUnavailable)?;
            if !self.address.visible(&self.auth) {
                return Err(MobileHistoryError::ConversationUnavailable);
            }
            // UniFFI вызывает эту команду из Swift, поэтому сетевой шаг идёт на исполнителе профиля.
            let executor = self
                .services
                .read_executor
                .as_ref()
                .ok_or(MobileHistoryError::WorkerUnavailable)?;
            let services = self.services.clone();
            let activation = activation.clone();
            let scope = self.address.scope;
            let result = executor
                .spawn(async move {
                    services
                        .source
                        .prepare_encrypted_send_to_expected(
                            &services.sync,
                            &activation,
                            scope,
                            topic,
                            markdown,
                        )
                        .await
                })
                .await
                .map_err(|_| MobileHistoryError::WorkerUnavailable)?
                .map(|saved| saved.public_id.to_string())
                .map_err(|_| MobileHistoryError::QueueWriteFailed);
            if result.is_ok() {
                self.foreground.send_replace(());
            }
            return result;
        }
        self.request_send(markdown, Vec::new(), None, None).await
    }

    /// Переключает реакцию владельца на подтверждённую строку этого окна.
    /// Загружает страницу голосовавших, если сервер разрешает просмотр.
    pub async fn poll_voters(
        &self,
        message_id: String,
        question: String,
        option: String,
        marker: Option<String>,
    ) -> Result<message_actions::MobilePollVoters, MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::PollVoters {
            message_id: message_id.clone(),
            question,
            option,
            marker,
            reply,
        })
        .await
    }

    /// Передаёт выбор варианта открытого опроса в Core.
    pub async fn vote_poll(
        &self,
        message_id: String,
        question: String,
        option: String,
        selected: bool,
    ) -> Result<(), MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::VotePoll {
            message_id: message_id.clone(),
            question,
            option,
            selected,
            reply,
        })
        .await
    }

    pub async fn toggle_reaction(
        &self,
        message_id: String,
        emoji: String,
    ) -> Result<MobileReactionToggle, MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::ToggleReaction {
            message_id: message_id.clone(),
            emoji,
            reply,
        })
        .await
    }

    /// Меняет личную отметку подтверждённого сообщения.
    pub async fn set_star(
        &self,
        message_id: String,
        starred: bool,
    ) -> Result<(), MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::SetStar {
            message_id: message_id.clone(),
            starred,
            reply,
        })
        .await
    }

    /// Строит постоянную ссылку для подтверждённой строки открытой истории.
    pub async fn copy_link(&self, message_id: String) -> Result<String, MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::CopyLink {
            message_id: message_id.clone(),
            reply,
        })
        .await
    }

    /// Сохраняет обычный текст, если версия строки всё ещё совпадает с версией редактора.
    pub async fn edit_text(
        &self,
        message_id: String,
        expected_body: String,
        expected_updated_at: Option<String>,
        markdown: String,
    ) -> Result<(), MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::EditText {
            message_id: message_id.clone(),
            expected_body,
            expected_updated_at,
            markdown,
            reply,
        })
        .await
    }

    /// Удаляет подтверждённую строку штатной командой Core для этого окна.
    pub async fn delete_message(&self, message_id: String) -> Result<(), MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::Delete {
            message_id: message_id.clone(),
            reply,
        })
        .await
    }

    /// Прерывает фоновую работу и ожидающие чтения. Повторный вызов безопасен.
    pub fn close(&self) {
        self.composer.lock().unwrap().closed = true;
        self.commands.lock().unwrap().take();
        self.close.send_replace(true);
    }
}

impl Drop for MobileHistorySubscription {
    /// Прерывает рабочий поток при освобождении экрана.
    fn drop(&mut self) {
        self.close();
    }
}

/// Последовательная работа подписки с окнами Core.
struct Worker {
    auth: Auth,            // Проверяет сессию до публикации и прерывает запрос после выхода.
    address: Arc<Address>, // Адрес неизменен на протяжении работы.
    services: HistoryServices, // Общие сервисы профиля.
    updates: watch::Sender<MobileHistorySnapshot>, // Публикует только последние подтверждённые строки.
    busy: Arc<Mutex<bool>>, // Синхронизирует принятие команды с публикацией результата.
    media_access: Option<MediaAccess>, // Допуск от последнего подтверждённого открытия.
    window: Option<HistoryWindow>, // Последнее подтверждённое окно Core.
    protected_chat: Option<bool>, // Последний режим из каталога для показа панели.
    first_unread_position: Option<MobileFirstUnreadPosition>, // Цель до подтверждения экраном.
    previous_first_unread_window: Option<(HistoryWindow, Option<MediaAccess>)>, // Окно для отмены незавершённого перехода.
    next_position_token: u64, // Номер следующего перехода в этой подписке.
    awaiting_fresh_visibility: bool, // Старый кадр нельзя использовать после смены окна.
    gallery_cursor: Option<workspace_core::storage::media::MediaHistoryCursor>, // Граница текущей последовательности страниц.
    gallery_started: bool, // Первая страница уже была прочитана.
    gallery_items:
        std::collections::HashMap<(Uuid, Uuid), workspace_core::storage::media::MediaHistoryItem>, // Проверенные записи выданных страниц.
    gallery_epoch: watch::Sender<u64>, // Отзывает превью при смене списка.
    composer: Arc<Mutex<Composer>>,    // Замороженная цель отправки и граница закрытия.
    visibility: watch::Receiver<Option<HashSet<Uuid>>>, // Последний отчёт по строкам этого окна.
    reads: ReadObservations,           // Итоги заданий по темам и ожидание отложенных повторов.
    resume: watch::Receiver<()>,       // Последний сигнал возврата приложения для этого входа.
    read_revalidation: ReadRevalidation, // Область, где ещё нужно сверить флаги с сервером.
    read_closed: watch::Receiver<bool>, // Граница между принятием отметки и закрытием.
    known_outgoing: HashSet<String>,   // Публичные UUID строк очереди и подтверждений.
}

/// Операция рабочего потока и цель для повтора.
#[derive(Clone, Copy)]
enum Request {
    Latest,     // Сверить доступ и открыть хвост.
    CatchUp,    // Обновить хвост, сохранив загруженный диапазон и редактор.
    Older(i64), // Расширить окно с внутренним ID Core.
}

/// Ждёт следующую ограниченную попытку сверки нового края.
async fn wait_for_catch_up_retry(deadline: Option<tokio::time::Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline).await;
    }
}

impl Worker {
    /// Обрабатывает запросы до закрытия, отзыва чата или завершения входа.
    async fn run(
        mut self,
        requests: mpsc::Receiver<Command>,
        sends: mpsc::Receiver<SendText>,
        actions: mpsc::Receiver<MessageAction>,
        previews: mpsc::Receiver<OpenReceivedAttachment>,
        gallery: mpsc::Receiver<GalleryRequest>,
        mut closed: watch::Receiver<bool>,
    ) {
        let mut sessions = std::pin::pin!(self.auth.subscribe());
        let auth = self.auth.clone();
        let address = self.address.clone();
        let updates = self.updates.clone();
        let sync = self.services.sync.clone();
        let access_changes = sync.subscribe();
        let changes = access_changes.resubscribe();
        let composer = self.composer.clone();
        let folder_changes = address.folders.as_ref().map(Folders::subscribe);
        tokio::select! {
            biased;
            _ = closed.changed() => {},
            () = async {
                loop {
                    if sessions.next().await.is_none() || address.confirmed(&auth, || ()).is_none() {
                        return;
                    }
                }
            } => {
                updates.send_replace(address.snapshot(MobileHistoryStatus::AccessLost, None));
            },
            () = Self::wait_for_topic_loss(&address, &auth, folder_changes) => {
                updates.send_replace(address.snapshot(MobileHistoryStatus::AccessLost, None));
            },
            () = Self::wait_for_revocation(&address, Some(&sync), access_changes) => {
                updates.send_replace(address.snapshot(MobileHistoryStatus::AccessLost, None));
            },
            () = self.load(requests, sends, actions, previews, gallery, changes) => {},
        }
        composer.lock().unwrap().target = None;
    }

    /// Останавливает окно при отзыве его стрима или темы из журнала Core.
    async fn wait_for_revocation(
        address: &Address,
        sync: Option<&CoreSync>,
        mut changes: broadcast::Receiver<SyncUpdate>,
    ) {
        loop {
            match changes.recv().await {
                Ok(event) if address.receives(&event) => match event.change {
                    SyncChange::HistoryAccessRevoked(HistoryRevocation::Stream(id))
                        if id == address.scope.stream_id =>
                    {
                        return;
                    }
                    SyncChange::HistoryAccessRevoked(HistoryRevocation::Topic {
                        stream_id,
                        topic_id,
                    }) if address.includes(HistoryScope {
                        stream_id,
                        topic_id: Some(topic_id),
                    }) =>
                    {
                        return;
                    }
                    SyncChange::MessengerReset => return,
                    _ => {}
                },
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // После отзыва или сброса Core убирает подтверждённые окна этой области.
                    if !sync.is_some_and(|sync| {
                        sync.history_windows(&address.owner, address.generation, address.scope)
                            .is_ok_and(|windows| windows.iter().any(|window| !window.needs_refresh))
                    }) {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
                _ => {}
            }
        }
    }

    /// Прерывает запрос или ожидание команды, когда каталог убирает точную тему.
    async fn wait_for_topic_loss(
        address: &Address,
        auth: &Auth,
        changes: Option<watch::Receiver<u64>>,
    ) {
        let Some(mut changes) = changes else {
            return std::future::pending().await;
        };
        while address.visible(auth) && changes.changed().await.is_ok() {}
    }

    /// Выполняет операции по одной и определяет, что можно повторить после ошибки.
    async fn load(
        &mut self,
        mut commands: mpsc::Receiver<Command>,
        mut sends: mpsc::Receiver<SendText>,
        mut actions: mpsc::Receiver<MessageAction>,
        mut previews: mpsc::Receiver<OpenReceivedAttachment>,
        mut gallery: mpsc::Receiver<GalleryRequest>,
        mut changes: broadcast::Receiver<SyncUpdate>,
    ) {
        let mut request = Request::Latest;
        let mut pending_creations = HashSet::new();
        let mut retries = 0;
        let mut retry_at = None;
        let mut catalog_changes = self.services.folders.subscribe();
        self.refresh_protected_chat();
        let mut key_changes = self.address.encryption.subscribe();
        loop {
            let opening = matches!(request, Request::Latest);
            let result = match request {
                Request::Latest => self.latest().await,
                Request::CatchUp => self.catch_up().await,
                Request::Older(id) => self.older(id).await,
            };
            let status = match result {
                Ok(window) => {
                    self.window = Some(window);
                    MobileHistoryStatus::Ready
                }
                Err(OpenHistoryError::AccessLost) => {
                    self.media_access = None;
                    self.window = None;
                    self.updates
                        .send_replace(self.address.snapshot(MobileHistoryStatus::AccessLost, None));
                    return;
                }
                Err(error) => {
                    let kind = match &error {
                        OpenHistoryError::AccessLost => "access_lost",
                        OpenHistoryError::MessageMissing => "message_missing",
                        OpenHistoryError::InvalidTarget => "invalid_target",
                        OpenHistoryError::StaleWindow => "stale_window",
                        OpenHistoryError::Auth(_) => "auth",
                        OpenHistoryError::Sync(_) => "sync",
                        OpenHistoryError::Source(_) => "source",
                    };
                    log::warn!("mobile_history event=load_failed kind={kind}");
                    if matches!(
                        error,
                        OpenHistoryError::MessageMissing | OpenHistoryError::StaleWindow
                    ) && !matches!(request, Request::CatchUp)
                    {
                        request = Request::Latest;
                    }
                    MobileHistoryStatus::Failed
                }
            };
            if let Some(window) = &self.window {
                for message in &window.messages {
                    pending_creations.remove(&message.id);
                }
                // Событие журнала может прийти раньше, чем его увидит REST.
                if matches!(request, Request::CatchUp)
                    && retries < 3
                    && (!pending_creations.is_empty() || window.newer != HistoryEdge::End)
                {
                    retry_at = Some(
                        tokio::time::Instant::now()
                            + std::time::Duration::from_millis(250 << retries),
                    );
                    retries += 1;
                } else if pending_creations.is_empty() && window.newer == HistoryEdge::End {
                    retry_at = None;
                }
            }
            let mut availability = self.updates.borrow().composer;
            if opening {
                self.composer.lock().unwrap().target = None;
                availability = if status == MobileHistoryStatus::Ready {
                    MobileComposerAvailability::Checking
                } else {
                    MobileComposerAvailability::Unavailable
                };
            }
            let snapshot = self.snapshot(status, availability);
            {
                let mut busy = self.busy.lock().unwrap();
                self.publish(snapshot);
                *busy = false;
            }
            if availability == MobileComposerAvailability::Checking {
                availability = self.check_composer(status).await;
            }
            self.retry_read_revalidation(status, availability).await;
            request = loop {
                tokio::select! {
                    Ok(()) = self.resume.changed() => {
                        retries = 0;
                        retry_at = None;
                        break self.resume_request();
                    }
                    () = wait_for_catch_up_retry(retry_at), if retry_at.is_some() => {
                        retry_at = None;
                        break Request::CatchUp;
                    }
                    Ok(()) = catalog_changes.changed() => {
                        self.refresh_protected_chat();
                        self.refresh(status, availability);
                    },
                    _ = key_changes.recv() => {
                        availability = self.check_composer(status).await;
                    },
                    next = commands.recv() => match next {
                        Some(Command::FirstUnread(reply)) => {
                            let result = self.first_unread_anchor().await.map(|result| result.map(|(id, _, _)| id));
                            let _ = reply.send(result);
                        }
                        Some(Command::OpenPosition(id, quoted_id, reply)) => {
                            let result = if self.first_unread_position.is_some() {
                                Err(MobileHistoryError::ActionBusy)
                            } else if status == MobileHistoryStatus::Ready {
                                if let Some(id) = id {
                                    let authorized = |worker: &Worker| {
                                        quoted_id.as_deref().is_none_or(|quoted_id| {
                                            worker.quote_scope(&id.to_string(), Some(quoted_id)).is_ok_and(|scope| {
                                                scope.stream_id == worker.address.scope.stream_id
                                                    && scope.topic_id == worker.address.scope.topic_id
                                                        .or(worker.address.expected_direct_topic)
                                            })
                                        })
                                    };
                                    if !authorized(self) {
                                        Err(MobileHistoryError::MessageUnavailable)
                                    } else {
                                        let window = self.message_window(id).await;
                                        if !authorized(self) {
                                            Err(MobileHistoryError::MessageUnavailable)
                                        } else {
                                            window.map(|result| {
                                                result.map(|(window, media)| (id.to_string(), window, media))
                                            })
                                        }
                                    }
                                } else {
                                    self.first_unread_anchor().await
                                }
                            } else {
                                Err(MobileHistoryError::MessageUnavailable)
                            }.map(|result| {
                                result.map(|(id, window, media_access)| {
                                    let already_visible = self.window.as_ref().is_some_and(|current|
                                        current.messages.iter().any(|message| message.id.to_string() == id));
                                    self.previous_first_unread_window = self.window.clone().map(|previous|
                                        (previous, self.media_access.clone()));
                                    if !already_visible {
                                        self.window = Some(window);
                                        self.media_access = media_access;
                                    }
                                    self.next_position_token = self.next_position_token.wrapping_add(1);
                                    self.first_unread_position = Some(MobileFirstUnreadPosition {
                                        token: self.next_position_token, message_id: id.clone(),
                                    });
                                    self.awaiting_fresh_visibility = true;
                                    self.refresh(MobileHistoryStatus::Ready, availability);
                                    id
                                })
                            });
                            let _ = reply.send(result);
                        }
                        Some(Command::ConfirmFirstUnread(token, cancel, reply)) => {
                            if self.first_unread_position.as_ref().is_some_and(|position| position.token == token) {
                                if let Some((window, media_access)) = self.previous_first_unread_window.take() {
                                    if cancel {
                                        self.window = Some(window);
                                        self.media_access = media_access;
                                    }
                                }
                                self.first_unread_position = None;
                                // Отчёт, отправленный до подтверждения, относится к старому кадру.
                                self.visibility.borrow_and_update();
                                self.refresh(status, availability);
                            }
                            let _ = reply.send(());
                        }
                        Some(Command::Retry) => {
                            if matches!(request, Request::CatchUp) {
                                retries = 0;
                                retry_at = None;
                            }
                            break request;
                        }
                        Some(Command::Older) => {
                            let Some(window) = &self.window else { return };
                            break Request::Older(window.id);
                        }
                        None => return,
                    },
                    Some(send) = sends.recv() => {
                        let result = self.submit(send.target, send.markdown, send.attachment, send.draft, send.reply_source).await;
                        if let Ok(id) = &result {
                            self.known_outgoing.insert(id.clone());
                            log::debug!("mobile_history event=send_queued message_id={id}");
                        } else if let Err(error) = &result {
                            log::debug!("mobile_history event=send_not_queued reason={error}");
                        }
                        let _ = send.reply.send(result);
                        self.refresh(status, availability);
                    },
                    Some(request) = gallery.recv() => {
                        self.handle_gallery(request);
                    },
                    Some(preview) = previews.recv() => {
                        self.authorize_preview(preview);
                    },
                    Some(action) = actions.recv() => {
                        self.apply_message_action(action).await;
                        self.refresh(status, availability);
                    },
                    Ok(()) = self.visibility.changed() => {
                        let active = self.visibility.borrow_and_update().is_some();
                        if self.first_unread_position.is_none() {
                            self.awaiting_fresh_visibility = false;
                        }
                        let activated = self.reads.set_active(active);
                        if activated {
                            self.retry_read_revalidation(status, availability).await;
                        }
                        self.observe_read(None, activated);
                    },
                    Some(topic_id) = self.reads.next_retry(), if self.reads.has_retries() => {
                        let scope = HistoryScope {
                            stream_id: self.address.scope.stream_id,
                            topic_id: Some(topic_id),
                        };
                        self.observe_read(Some(scope), true);
                    },
                    change = changes.recv() => {
                        match change {
                            Ok(event) if self.address.receives(&event) => match event.change {
                                SyncChange::HistoryMessageCreated { scope, message_id }
                                    if self.address.includes(scope) => {
                                    self.known_outgoing.insert(message_id.to_string());
                                    self.refresh(status, availability);
                                    if self.window.as_ref().is_some_and(|window|
                                        !window.messages.iter().any(|message| message.id == message_id)
                                    ) {
                                        pending_creations.insert(message_id);
                                        if retry_at.is_none() {
                                            retries = 0;
                                            break Request::CatchUp;
                                        }
                                    }
                                }
                                SyncChange::QuickReactionUsageChanged => {
                                    let snapshot = self.updates.borrow().clone();
                                    self.publish(snapshot);
                                }
                                SyncChange::HistoryMessageChanged { message_id }
                                | SyncChange::HistoryMessageReactionsChanged { message_id }
                                | SyncChange::HistoryMessageStarChanged { message_id, .. }
                                    if self.updates.borrow().rows.iter().any(|row| row.id == message_id.to_string()) =>
                                {
                                    self.refresh(status, availability);
                                }
                                SyncChange::HistoryReadChanged { scope }
                                    if self.read_scope_matches(scope) => {
                                    self.refresh(status, availability);
                                    self.observe_read(Some(scope), true);
                                }
                                SyncChange::HistoryReadRevalidate { scope }
                                    if scope.is_none_or(|scope| self.read_scope_matches(scope)) =>
                                {
                                    self.read_revalidation.merge(scope);
                                    self.retry_read_revalidation(status, availability).await;
                                }
                                SyncChange::OutboxChanged { scope } if self.address.includes(scope) => {
                                    self.refresh(status, availability);
                                }
                                SyncChange::MessengerSourceReady => {
                                    if availability == MobileComposerAvailability::Unavailable && self.window.is_some() {
                                        availability = self.check_composer(status).await;
                                    }
                                    self.retry_read_revalidation(status, availability).await;
                                    self.observe_read(None, true);
                                    if !pending_creations.is_empty() && retry_at.is_none() {
                                        retries = 0;
                                        break Request::CatchUp;
                                    }
                                }
                                _ => {}
                            },
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                self.refresh(status, availability);
                                // Журнал мог пометить край, даже если подписка пропустила ID сообщения.
                                if retry_at.is_none() && self.window.as_ref().is_some_and(|window|
                                    window.newer == HistoryEdge::Unchecked
                                ) {
                                    retries = 0;
                                    break Request::CatchUp;
                                }
                            },
                            Err(broadcast::error::RecvError::Closed) => return,
                            _ => {}
                        }
                    },
                }
            };
        }
    }

    /// Запрашивает разрешение Core для текущего владельца, входа и области.
    async fn resolve_target(
        &self,
    ) -> Result<CurrentPlainSendTarget, workspace_core::messenger::send::DirectSendError> {
        let address = &self.address;
        self.services
            .source
            .resolve_current_plain_send(
                &self.services.sync,
                &address.owner,
                address.generation,
                address.scope,
            )
            .await
    }

    /// Публикует доступность ввода после запроса назначения.
    async fn check_composer(&mut self, status: MobileHistoryStatus) -> MobileComposerAvailability {
        use workspace_core::messenger::send::DirectSendError;
        let target = self.resolve_target().await;
        let encrypted = if matches!(&target, Err(DirectSendError::EncryptionUnavailable)) {
            match self.address.activation.as_ref() {
                Some(activation) => Some(
                    self.services
                        .source
                        .encrypted_send_key(&self.services.sync, activation, self.address.scope)
                        .await,
                ),
                None => None,
            }
        } else {
            None
        };
        let (availability, encrypted_topic) = match (&target, encrypted) {
            (Ok(_), _) => (MobileComposerAvailability::Ready, None),
            (_, Some(Ok(target))) => (
                MobileComposerAvailability::EncryptedReady,
                Some(target.topic_id),
            ),
            (
                _,
                Some(Err(workspace_core::messenger::encrypted_send::EncryptedMessageError::Key(
                    workspace_core::messenger::encryption::EncryptionError::MissingKey,
                ))),
            ) => (MobileComposerAvailability::EncryptedLocked, None),
            _ => (MobileComposerAvailability::Unavailable, None),
        };
        {
            let mut composer = self.composer.lock().unwrap();
            composer.cached_draft_denied = matches!(
                &target,
                Err(DirectSendError::AccessLost
                    | DirectSendError::EncryptionUnavailable
                    | DirectSendError::TopicUnavailable)
            );
            composer.encrypted_topic = encrypted_topic;
            composer.target = target.ok();
        }
        let snapshot = self.snapshot(status, availability);
        self.publish(snapshot);
        availability
    }

    /// Снова проверяет замороженное назначение и сохраняет одну запись очереди Core.
    async fn submit(
        &self,
        frozen: CurrentPlainSendTarget,
        markdown: String,
        attachment: Vec<Arc<AttachmentTransfer>>,
        draft: Option<workspace_core::storage::DraftVersion>,
        reply_source: Option<Uuid>,
    ) -> Result<String, MobileHistoryError> {
        let target = self
            .resolve_target()
            .await
            .map_err(|_| MobileHistoryError::ComposerUnavailable)?;
        let address = &self.address;
        let source = if let Some(id) = reply_source.filter(|_| target.same_destination(&frozen)) {
            Some(
                self.services
                    .source
                    .verify_plain_reply(
                        &self.services.sync,
                        &address.owner,
                        address.generation,
                        target.history_scope(),
                        id,
                    )
                    .await
                    .map_err(|_| MobileHistoryError::MessageUnavailable)?,
            )
        } else {
            None
        };
        let mut composer = self.composer.lock().unwrap();
        if composer.closed {
            return Err(MobileHistoryError::Closed);
        }
        address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        if !target.same_destination(&frozen) {
            // Следующее нажатие использует свежий адрес. Текущее оставляет текст редактору.
            composer.target = Some(target);
            return Err(
                if draft.is_some() || !attachment.is_empty() || reply_source.is_some() {
                    MobileHistoryError::DraftDestinationChanged
                } else {
                    MobileHistoryError::ComposerUnavailable
                },
            );
        }
        if let Some(source) = source {
            let author = if source.is_own_message() {
                "You"
            } else {
                "Participant"
            };
            return self
                .services
                .sync
                .prepare_current_plain_reply(&target, markdown, draft, &source, author)
                .map(|saved| saved.public_id.to_string())
                .map_err(|error| match error {
                    PrepareSendError::SourceChanged => MobileHistoryError::MessageUnavailable,
                    PrepareSendError::InvalidText => MobileHistoryError::InvalidMessage,
                    PrepareSendError::Sync(SyncError::Auth(_)) => {
                        MobileHistoryError::SessionUnavailable
                    }
                    PrepareSendError::Sync(SyncError::Storage(StorageError::StaleDraftAccess)) => {
                        MobileHistoryError::ComposerUnavailable
                    }
                    _ => MobileHistoryError::QueueWriteFailed,
                });
        }
        let draft_text = markdown.clone();
        let save = |target: &CurrentPlainSendTarget, markdown| {
            self.services
                .sync
                .prepare_current_plain_send_with_draft(
                    target,
                    markdown,
                    draft.map(|version| (version, draft_text.as_str())),
                )
                .map(|saved| saved.public_id.to_string())
                .map_err(|error| match error {
                    PrepareSendError::InvalidText => MobileHistoryError::InvalidMessage,
                    PrepareSendError::Sync(SyncError::Auth(_)) => {
                        MobileHistoryError::SessionUnavailable
                    }
                    PrepareSendError::Sync(SyncError::Storage(StorageError::StaleDraftAccess)) => {
                        MobileHistoryError::ComposerUnavailable
                    }
                    _ => MobileHistoryError::QueueWriteFailed,
                })
        };
        AttachmentTransfer::commit_group(&attachment, address, &target, markdown, save)
    }

    /// Обновляет подсказку интерфейсу при изменении каталога.
    fn refresh_protected_chat(&mut self) {
        self.protected_chat = self.services.source.cached_chat_encryption(
            &self.services.sync,
            &self.address.owner,
            self.address.generation,
            self.address.scope.stream_id,
        );
    }

    /// Читает очередь перед историей, чтобы подтверждение между чтениями не оставило дубль.
    fn snapshot(
        &mut self,
        status: MobileHistoryStatus,
        availability: MobileComposerAvailability,
    ) -> MobileHistorySnapshot {
        let address = &self.address;
        let sync = &self.services.sync;
        let protected_chat = self.protected_chat;
        let Some(window) = &mut self.window else {
            let mut snapshot = address.snapshot(status, None);
            snapshot.composer = availability;
            snapshot.protected_chat = protected_chat;
            return snapshot;
        };
        let outbox = sync
            .outbox(&address.owner, address.generation, address.scope)
            .unwrap_or_default();
        let queued = outbox
            .iter()
            .map(|entry| entry.snapshot.public_id.to_string())
            .collect::<HashSet<_>>();
        self.known_outgoing.extend(queued.iter().cloned());
        if let Ok(Some(refreshed)) = sync.refresh_history_window(
            &address.owner,
            address.generation,
            address.scope,
            window.id,
        ) {
            *window = refreshed;
        }
        let mut snapshot = address.snapshot(status, Some(window));
        snapshot.protected_chat = protected_chat;
        snapshot.composer = availability;
        snapshot.first_unread_position = self.first_unread_position.clone();
        if availability == MobileComposerAvailability::Ready {
            let composer = self.composer.lock().unwrap();
            snapshot.reply_topic = composer
                .target
                .as_ref()
                .filter(|target| target.supports_reply())
                .and_then(|target| target.history_scope().topic_id)
                .map(|id| id.to_string());
        }
        let mut ids = snapshot
            .rows
            .iter()
            .map(|row| row.id.clone())
            .collect::<HashSet<_>>();
        self.known_outgoing.retain(|id| !ids.contains(id));
        if !matches!(window.newer, HistoryEdge::More(_)) && !self.known_outgoing.is_empty() {
            let candidates = self
                .known_outgoing
                .iter()
                .filter_map(|id| id.parse().ok())
                .collect::<Vec<_>>();
            let confirmed = sync.confirmed_outgoing(
                &address.owner,
                address.generation,
                address.scope,
                &candidates,
            );
            let mut rows = confirmed
                .iter()
                .flatten()
                .filter_map(|row| {
                    let mut row = MobileHistoryRow::confirmed(row, address)?;
                    // Пока подтверждение вне окна, допуск к байтам для этой строки отсутствует.
                    row.received_attachments.clear();
                    row.unread = false;
                    if !ids.insert(row.id.clone()) {
                        return None;
                    }
                    snapshot
                        .rows
                        .last()
                        .is_none_or(|last| (&last.sent_at, &last.id) < (&row.sent_at, &row.id))
                        .then_some(row)
                })
                .collect::<Vec<_>>();
            if confirmed.is_ok() {
                let appended = rows
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect::<HashSet<_>>();
                self.known_outgoing
                    .retain(|id| queued.contains(id) || appended.contains(id.as_str()));
            }
            rows.sort_unstable_by(|a, b| (&a.sent_at, &a.id).cmp(&(&b.sent_at, &b.id)));
            snapshot.rows.extend(rows);
        }
        let native_actions = self.deletion_supported();
        for row in &mut snapshot.rows {
            row.copy_link &= native_actions;
        }
        let deletion_supported =
            snapshot.rows.iter().any(|row| row.deletable) && self.deletion_supported();
        for row in snapshot.rows.iter_mut().filter(|row| row.deletable) {
            row.deletable = deletion_supported
                && row.id.parse().is_ok_and(|id| {
                    !self.services.source.awaits_history_deletion(
                        &address.owner,
                        address.generation,
                        id,
                    )
                });
        }
        let supports_quote = snapshot.reply_topic.is_some();
        snapshot.rows.extend(outbox.into_iter().filter_map(|entry| {
            let decrypted;
            let (body, protection, protection_key_id, protection_topic_id) = match &entry
                .snapshot
                .body
            {
                workspace_core::storage::PreparedSendBody::Markdown(body) => {
                    (body.as_str(), MobileMessageProtection::Plain, None, None)
                }
                workspace_core::storage::PreparedSendBody::Encrypted {
                    key_id, ciphertext, ..
                } => {
                    decrypted = address
                        .activation
                        .as_ref()
                        .and_then(|activation| {
                            address
                                .encryption
                                .prepare(activation, address.scope.stream_id, *key_id)
                                .ok()
                        })
                        .and_then(|prepared| {
                            address.encryption.accept(prepared.decrypt(ciphertext)).ok()
                        })
                        .and_then(|access| access.with_body(str::to_owned));
                    let protection = if decrypted.is_some() {
                        MobileMessageProtection::Decrypted
                    } else {
                        MobileMessageProtection::Locked
                    };
                    (
                        decrypted.as_deref().unwrap_or(""),
                        protection,
                        Some(key_id.to_string()),
                        None,
                    )
                }
            };
            let id = entry.snapshot.public_id.to_string();
            if !ids.insert(id.clone()) {
                return None;
            }
            // Только открытый текст очереди даёт метаданные карточек. Допуск к файлам
            // выдаётся отдельно после подтверждения строки в окне истории.
            let attachments = if protection == MobileMessageProtection::Plain {
                received_attachments::markdown_references(body)
            } else {
                Vec::new()
            };
            let render_body = (protection == MobileMessageProtection::Plain).then(|| {
                let quote = MobileQuoteHeader::from_markdown(body);
                attachment_presentation(
                    quote.as_ref().map_or(body, |quote| quote.answer.as_str()),
                    &attachments,
                )
            });
            let quote_blocks = (protection == MobileMessageProtection::Plain)
                .then(|| multiple_quote_blocks(body, &attachments))
                .flatten();
            Some(MobileHistoryRow {
                call_id: None,
                id,
                protection,
                protection_key_id,
                key_request_id: None,
                protection_topic_id,
                body: body.to_owned(),
                render_body,
                sent_at: String::new(),
                direction: MobileHistoryDirection::Outgoing,
                delivery: entry.status.into(),
                reactions: Vec::new(),
                received_attachments: attachments,
                unread: false,
                editable: false,
                deletable: false,
                starred: None,
                copy_link: false,
                forward_topic: None,
                forward_author: None,
                forward_card: (protection == MobileMessageProtection::Plain)
                    .then(|| MobileForwardCard::from_markdown(body))
                    .flatten(),
                reply_topic: None,
                quote: (supports_quote && protection == MobileMessageProtection::Plain)
                    .then(|| MobileQuoteHeader::from_markdown(body))
                    .flatten(),
                quote_blocks,
                updated_at: None,
            })
        }));
        snapshot
    }

    /// Обновляет полный снимок после события Core в текущей области.
    fn refresh(&mut self, status: MobileHistoryStatus, availability: MobileComposerAvailability) {
        let snapshot = self.snapshot(status, availability);
        self.publish(snapshot);
    }

    /// Показывает кэш только после проверки Core, затем загружает свежий хвост.
    async fn latest(&mut self) -> Result<HistoryWindow, OpenHistoryError> {
        self.composer.lock().unwrap().target = None;
        self.refresh(
            MobileHistoryStatus::Loading,
            MobileComposerAvailability::Checking,
        );
        let address = self.address.clone();
        let services = self.services.clone();
        let mut opening = services
            .source
            .open_latest_history(
                &services.sync,
                &address.owner,
                address.generation,
                address.scope,
            )
            .await?;
        self.media_access = opening.media_access();
        self.gallery_cursor = None;
        self.gallery_started = false;
        self.gallery_items.clear();
        self.gallery_epoch
            .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
        if self.window.is_none() {
            self.window = opening.cached.take();
            if self.window.is_some() {
                self.refresh(
                    MobileHistoryStatus::Loading,
                    MobileComposerAvailability::Checking,
                );
            }
        }
        opening.refresh().await
    }

    /// Проверяет серверную границу и строку вокруг неё, не меняя видимое окно.
    async fn first_unread_anchor(
        &self,
    ) -> Result<Option<(String, HistoryWindow, Option<MediaAccess>)>, MobileHistoryError> {
        let address = &self.address;
        let services = &self.services;
        if self.window.is_none() {
            return Err(MobileHistoryError::MessageUnavailable);
        }
        for _ in 0..2 {
            address
                .confirmed(&self.auth, || ())
                .ok_or(MobileHistoryError::SessionUnavailable)?;
            if !address.visible(&self.auth) {
                return Err(MobileHistoryError::ConversationUnavailable);
            }
            let anchor = services
                .source
                .first_unread(
                    &services.sync,
                    &address.owner,
                    address.generation,
                    address.scope,
                )
                .await
                .map_err(|_| MobileHistoryError::ActionFailed)?;
            address
                .confirmed(&self.auth, || ())
                .ok_or(MobileHistoryError::SessionUnavailable)?;
            if !address.visible(&self.auth) {
                return Err(MobileHistoryError::ConversationUnavailable);
            }
            let Some(anchor) = anchor else {
                return Ok(None);
            };
            if !anchor.eligible {
                return Ok(None);
            }
            let boundary = anchor.boundary;
            if boundary.target.scope.stream_id != address.scope.stream_id
                || address
                    .scope
                    .topic_id
                    .is_some_and(|topic| topic != boundary.target.topic_id)
            {
                return Err(MobileHistoryError::ConversationUnavailable);
            }
            let id = boundary.target.message_id;
            let Some((window, media_access)) = self.message_window(id).await? else {
                continue;
            };
            {
                if window.messages.iter().any(|row| {
                    row.id == id
                        && row.topic_id == boundary.target.topic_id
                        && row.metadata.created_at == boundary.created_at
                        && row.read == Some(false)
                        && row.read_eligible()
                }) {
                    return Ok(Some((id.to_string(), window, media_access)));
                }
            }
        }
        Ok(None)
    }

    /// Загружает окно вокруг подтверждённого сообщения и повторно проверяет адрес.
    async fn message_window(
        &self,
        id: Uuid,
    ) -> Result<Option<(HistoryWindow, Option<MediaAccess>)>, MobileHistoryError> {
        let address = &self.address;
        let services = &self.services;
        address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let opening = if let Some(topic) = address.scope.topic_id {
            services
                .source
                .open_topic_history_with_media(
                    &services.sync,
                    &address.owner,
                    address.generation,
                    address.scope.stream_id,
                    topic,
                    id,
                )
                .await
        } else {
            let target = NotificationTarget {
                context: address.owner.clone(),
                scope: address.scope,
                message_id: id.to_string(),
            };
            services
                .source
                .open_direct_history_with_media(&services.sync, &target, address.generation)
                .await
        };
        address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let (window, media_access) = match opening {
            Ok(opening) => (opening.window, opening.media_access),
            Err(OpenHistoryError::MessageMissing | OpenHistoryError::StaleWindow) => {
                return Ok(None);
            }
            Err(_) => return Err(MobileHistoryError::ActionFailed),
        };
        let window = services
            .sync
            .refresh_history_window(&address.owner, address.generation, address.scope, window.id)
            .map_err(|_| MobileHistoryError::ActionFailed)?;
        Ok(window
            .filter(|window| {
                window.messages.iter().any(|row| {
                    row.id == id
                        && address
                            .expected_direct_topic
                            .is_none_or(|topic| row.topic_id == topic)
                })
            })
            .map(|window| (window, media_access)))
    }

    /// Выбирает сверку существующего окна или повтор первого открытия.
    fn resume_request(&self) -> Request {
        if self.window.is_some() {
            Request::CatchUp
        } else {
            Request::Latest
        }
    }

    /// Сверяет новый край окна Core и сохраняет старые страницы до публикации.
    async fn catch_up(&self) -> Result<HistoryWindow, OpenHistoryError> {
        let window = self.window.as_ref().ok_or(OpenHistoryError::StaleWindow)?;
        let result = self
            .services
            .source
            .refresh_history_newer(
                &self.services.sync,
                &self.address.owner,
                self.address.generation,
                self.address.scope,
                window.id,
            )
            .await;
        if let Err(error) = &result {
            log::debug!("mobile_history event=catch_up_failed reason={error}");
        }
        result
    }

    /// Расширяет окно. После 404 Core отличает исчезнувший маркер от отзыва разговора.
    async fn older(&self, id: i64) -> Result<HistoryWindow, OpenHistoryError> {
        let address = &self.address;
        let mut snapshot = self.updates.borrow().clone();
        snapshot.older = MobileHistoryOlder::Loading;
        self.publish(snapshot);
        self.services
            .source
            .load_older_history_rechecking_marker(
                &self.services.sync,
                &address.owner,
                address.generation,
                address.scope,
                id,
            )
            .await
    }

    /// Публикует снимок под проверкой поколения, чтобы запоздавший запрос не открыл старые строки.
    fn publish(&self, mut snapshot: MobileHistorySnapshot) {
        snapshot.quick_reactions = self
            .services
            .sync
            .quick_reaction_usage(&self.address.owner, self.address.generation)
            .map(|usage| usage.ranked())
            .unwrap_or_default();
        self.address.confirmed(&self.auth, || {
            self.updates.send_if_modified(|previous| {
                if *previous == snapshot {
                    return false;
                }
                *previous = snapshot;
                true
            });
        });
    }
}

#[cfg(test)]
mod tests;

/// Держит вход в комнату до явного выхода из звонка.
#[derive(uniffi::Object)]
pub struct MobileWorkspaceCall {
    grant: Mutex<Option<workspace_core::messenger::calls::WorkspaceCallGrant>>, // Одноразовый вход.
    source: Arc<MessengerSource>,     // Источник исходного профиля.
    auth: Auth,                       // Проверяет поколение входа.
    owner: CoreOwnerContext,          // Владелец комнаты при входе.
    generation: SessionGeneration,    // Поколение исходного входа.
    executor: tokio::runtime::Handle, // Выполняет сетевые команды.
}

#[uniffi::export]
impl MobileWorkspaceCall {
    /// Передаёт данные только медиаадаптеру текущего звонка.
    pub fn access(&self) -> Result<Vec<String>, MobileHistoryError> {
        let grant = self.grant.lock().unwrap();
        let grant = grant.as_ref().ok_or(MobileHistoryError::Closed)?;
        self.auth
            .with_confirmed_generation(&self.owner, self.generation, || {
                grant.with_access(|url, token| vec![url.to_string(), token.to_owned()])
            })
            .map_err(|_| MobileHistoryError::SessionUnavailable)
    }

    /// Завершает вход один раз.
    pub async fn leave(&self) -> Result<(), MobileHistoryError> {
        let grant = self
            .grant
            .lock()
            .unwrap()
            .take()
            .ok_or(MobileHistoryError::Closed)?;
        let source = self.source.clone();
        let auth = self.auth.clone();
        self.executor
            .spawn(async move { source.leave_workspace_meet(&auth, grant).await })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
            .map_err(|_| MobileHistoryError::ActionUnconfirmed)
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Входит во встречу только после проверки её принадлежности текущей теме.
    pub async fn join_workspace_call(
        &self,
        id: String,
    ) -> Result<Arc<MobileWorkspaceCall>, MobileHistoryError> {
        if *self.close.borrow() || self.composer.lock().unwrap().encrypted_topic.is_some() {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let topic = self
            .address
            .scope
            .topic_id
            .ok_or(MobileHistoryError::InvalidTopic)?;
        let meet: Uuid = id.parse().map_err(|_| MobileHistoryError::InvalidMessage)?;
        let executor = self
            .services
            .read_executor
            .clone()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        let source = self.services.source.clone();
        let auth = self.auth.clone();
        let owner = self.address.owner.clone();
        let generation = self.address.generation;
        let device = self.services.device_id;
        let task_source = source.clone();
        let task_auth = auth.clone();
        let grant = executor
            .spawn(async move {
                let card = task_source
                    .get_workspace_meet(&task_auth, &owner, generation, meet)
                    .await
                    .map_err(|_| MobileHistoryError::ActionFailed)?
                    .ok_or(MobileHistoryError::MessageUnavailable)?;
                if card.topic_uuid != topic {
                    return Err(MobileHistoryError::MessageUnavailable);
                }
                task_source
                    .join_workspace_meet(&task_auth, &owner, generation, meet, device)
                    .await
                    .map_err(|_| MobileHistoryError::ActionUnconfirmed)
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)??;
        Ok(Arc::new(MobileWorkspaceCall {
            grant: Mutex::new(Some(grant)),
            source,
            auth,
            owner: self.address.owner.clone(),
            generation,
            executor,
        }))
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Создаёт встречу с UUID попытки, который сохраняется при повторе.
    pub async fn create_workspace_call(&self, id: String) -> Result<String, MobileHistoryError> {
        if *self.close.borrow() || self.composer.lock().unwrap().encrypted_topic.is_some() {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let topic = self
            .address
            .scope
            .topic_id
            .ok_or(MobileHistoryError::InvalidTopic)?;
        let meet: Uuid = id.parse().map_err(|_| MobileHistoryError::InvalidMessage)?;
        let executor = self
            .services
            .read_executor
            .clone()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        let source = self.services.source.clone();
        let auth = self.auth.clone();
        let owner = self.address.owner.clone();
        let generation = self.address.generation;
        executor
            .spawn(async move {
                // После неопределённого ответа повтор сначала сверяет тот же UUID.
                if let Some(card) = source
                    .get_workspace_meet(&auth, &owner, generation, meet)
                    .await
                    .map_err(|_| MobileHistoryError::ActionUnconfirmed)?
                {
                    if card.topic_uuid != topic {
                        return Err(MobileHistoryError::MessageUnavailable);
                    }
                    return Ok(card.uuid.to_string());
                }
                let card = source
                    .create_workspace_meet(&auth, &owner, generation, topic, meet)
                    .await
                    .map_err(|_| MobileHistoryError::ActionUnconfirmed)?;
                Ok(card.uuid.to_string())
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?
    }
}
