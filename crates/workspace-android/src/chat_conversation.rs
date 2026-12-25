//! Передаёт Kotlin историю лички или темы и очередь обычных сообщений Core.

mod calls;
mod media;
mod message_actions;
mod operations;
mod polls;
mod quotes;
mod stickers;
mod unread;

pub use calls::{
    AndroidWorkspaceCallMedia, WorkspaceCallEntry, WorkspaceCallError, WorkspaceCallSession,
    WorkspaceCallStatus,
};
pub use media::ChatUploadedAttachment;
pub use message_actions::{
    ChatForwardEntry, ChatReaction, ChatReactionOption, ChatReactionToggle,
    chat_default_quick_reactions, chat_quick_reactions,
};
pub use operations::ChatTextDraft;
pub use polls::{
    ChatPoll, ChatPollChoice, ChatPollQuestion, ChatPollVoter, ChatPollVotersPage, ChatPreparedPoll,
};
pub use quotes::ChatQuoteEntry;
pub use stickers::{
    ChatStickerCategory, ChatStickerEntry, ChatStickerImage, ChatStickerPage, ChatStickerQuery,
};
pub use unread::ChatUnreadAnchor;

use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use futures::StreamExt;
use tokio::sync::{Mutex, broadcast, watch};
use workspace_core::{
    context::{OwnerContext as CoreOwner, SessionGeneration},
    messenger::{
        history::{MediaAccess, OpenHistoryError},
        message_actions::{history_delete_target, is_text_only_edit_candidate},
        send::{CurrentPlainSendTarget, DirectSendError},
    },
    runtime::SourceError,
    storage::{DeliveryStatus, DraftVersion, HistoryEdge, HistoryScope},
    sync::{PrepareSendError, SyncChange, SyncError, SyncUpdate},
};

use crate::{
    attachments::WorkspaceAttachmentInfo,
    profile::{ProfileServices, WorkspaceProfile},
    sections::{SectionReadError, SectionWriteError, parse_resource},
    session::OwnerContext,
};

/// Статус обычного сообщения в истории или исходящей очереди.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ChatMessageDelivery {
    Confirmed, // Строку подтвердил сервер.
    Waiting,   // Core записал сообщение в очередь.
    Sending,   // Core отправляет первую попытку.
    Uncertain, // Core ещё ищет серверное подтверждение.
    Failed,    // Показан подтверждённый отказ или потеря допуска к отправке.
}

/// Строка разговора, которую может показать первый Android-клиент.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatMessageEntry {
    pub id: String,                                // Публичный UUID размещения.
    pub call_id: Option<String>,                   // UUID встречи подтверждённой сервером карточки.
    pub body: Option<String>, // Открытый Markdown. None для защищённого или иного формата.
    pub sticker_id: Option<String>, // UUID отдельной карточки стикера из нативного Markdown.
    pub poll: Option<ChatPoll>, // Доступная карточка обычного опроса.
    pub native_formatting: bool, // Нативный источник разрешает проекцию Markdown.
    pub display_body: Option<String>, // Текст для показа без самостоятельных ссылок на цитаты.
    pub quotes: Vec<ChatQuoteEntry>, // Цитаты в порядке сообщения, без доступа к посторонней истории.
    pub forwards: Vec<ChatForwardEntry>, // Карточки пересылки, включая доступный обычный текст.
    pub attachments: Vec<WorkspaceAttachmentInfo>, // Прямые карточки обычных вложений из тела.
    pub author_id: Option<String>,   // UUID автора, если сервер его указал.
    pub own: bool,                   // Автор совпадает с текущим пользователем.
    pub sent_at: Option<String>,     // Серверное время, если сообщение уже подтверждено.
    pub updated_at: Option<String>,  // Серверная редакция для проверки открытой правки.
    pub read: Option<bool>,          // Флаг прочтения в текущем входе, если его сообщил сервер.
    pub starred: Option<bool>,       // Личная отметка владельца, если её подтвердил сервер.
    pub delivery: ChatMessageDelivery, // Статус доставки и сверки в Core.
    pub reactions: Vec<ChatReaction>, // Подтверждённые эмодзи и счётчики.
    pub can_reply: bool,             // Тема отправки совпадает с темой обычного сообщения.
    pub can_react: bool,             // Нативный Markdown подходит для реакции.
    pub can_star: bool,              // Для строки доступна личная отметка.
    pub can_forward: bool,           // Открытое тело допускает пересылку обычного сообщения.
    pub can_edit: bool,              // Своё обычное сообщение подходит для правки.
    pub can_delete: bool,            // Свою строку ещё можно отправить на удаление.
    pub deletion_pending: bool,      // Core уже ждёт подтверждения удаления этой строки.
}

/// Подтверждённое окно и исходящая очередь текущего разговора.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatConversationSnapshot {
    pub rows: Vec<ChatMessageEntry>, // Видимые строки по порядку, без дублей очереди и истории.
    pub has_older: bool,             // Сервер подтвердил доступность предыдущей страницы.
    pub has_newer: bool,             // После открытой границы есть более новые сообщения.
    pub stickers_available: bool,    // Нативная цель разрешает текущий маршрут стикеров.
    pub formatting_available: bool,  // Точная цель поддерживает нативный Markdown редактора.
    pub polls_available: bool,       // Открытая нативная тема допускает новый опрос.
    pub composer_available: bool,    // Согласовано отправлять обычный текст в текущем назначении.
    pub attachments_available: bool, // История и назначение подтвердили возможность прикрепить обычный файл.
    pub calls_available: bool, // Обычная нативная тема и идентичность устройства подтверждены.
}

/// Параметры открытой истории и проверенное назначение редактора.
struct ConversationState {
    window_id: i64,                              // Локальное подтверждённое окно Core.
    send_target: Option<CurrentPlainSendTarget>, // None без подтверждённой отправки текста.
}

/// Слежение за изменениями, доступное одному Kotlin-читателю.
struct ConversationReader {
    updates: broadcast::Receiver<SyncUpdate>, // События всех аккаунтов из одного Sync.
    previous: Option<ChatConversationSnapshot>, // Не передаём повтор уже видимого снимка.
}

/// Открытая история и команды для точного контекста и поколения.
#[derive(uniffi::Object)]
pub struct ChatConversation {
    profile: Weak<ProfileServices>, // Закрытый профиль не удерживается маршрутом.
    owner: CoreOwner,               // Аккаунт и проект, подтвердившие разговор.
    generation: SessionGeneration,  // Номер исходного входа.
    scope: HistoryScope,            // UUID стрима и при наличии конкретной темы.
    media_access: Option<MediaAccess>, // Подтверждённый допуск к вложениям текущей истории.
    state: Mutex<ConversationState>, // Сериализует догрузку и обновление окна.
    reader: Mutex<ConversationReader>, // Сериализует чтение событий из Kotlin.
    changed: watch::Sender<u64>,    // Будит читателя после локальной замены окна.
    closed: watch::Sender<bool>,    // Отзывает команды закрытого разговора.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Подтверждает доступ к теме или личке и открывает последний хвост истории.
    pub async fn open_chat_conversation(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: String,
        topic_id: Option<String>,
    ) -> Result<Arc<ChatConversation>, SectionReadError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let scope = HistoryScope {
            stream_id: parse_resource(&stream_id)?,
            topic_id: topic_id.as_deref().map(parse_resource).transpose()?,
        };
        let updates = services.sync.subscribe();
        let opening = services
            .source
            .open_latest_history(&services.sync, &owner, generation, scope)
            .await?;
        let media_access = opening.media_access();
        let window = match opening.refresh().await {
            Ok(window) => window,
            Err(error) => {
                let error = SectionReadError::from(error);
                if error != SectionReadError::Unavailable {
                    return Err(error);
                }
                opening.cached.ok_or(error)?
            }
        };
        let send_target = services
            .source
            .resolve_current_plain_send(&services.sync, &owner, generation, scope)
            .await
            .ok();
        self.services()?;
        services
            .auth
            .with_confirmed_generation(&owner, generation, || ())?;
        Ok(Arc::new(ChatConversation {
            profile: Arc::downgrade(&services),
            owner,
            generation,
            scope,
            media_access,
            state: Mutex::new(ConversationState {
                window_id: window.id,
                send_target,
            }),
            reader: Mutex::new(ConversationReader {
                updates,
                previous: None,
            }),
            changed: watch::channel(0).0,
            closed: watch::channel(false).0,
        }))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Ждёт новый снимок текущей истории или возвращает None после закрытия маршрута.
    pub async fn next(&self) -> Result<Option<ChatConversationSnapshot>, SectionReadError> {
        let mut closed = self.closed.subscribe();
        let mut changed = self.changed.subscribe();
        let mut reader = self.reader.lock().await;
        if *closed.borrow() {
            return Ok(None);
        }
        let mut sessions = Box::pin(self.services()?.auth.subscribe());
        while !*closed.borrow() {
            changed.borrow_and_update();
            let snapshot = self.snapshot().await?;
            if reader.previous.as_ref() != Some(&snapshot) {
                reader.previous = Some(snapshot.clone());
                return Ok(Some(snapshot));
            }
            tokio::select! {
                biased;
                _ = closed.changed() => return Ok(None),
                update = reader.updates.recv() => match update {
                    Ok(update) if update.context != self.owner || update.generation != self.generation => continue,
                    Ok(update) => {
                        if let SyncChange::HistoryMessageCreated { scope, .. } = update.change
                            && scope.stream_id == self.scope.stream_id
                            && self.scope.topic_id.is_none_or(|topic| Some(topic) == scope.topic_id)
                        {
                            tokio::select! {
                                biased;
                                _ = closed.changed() => return Ok(None),
                                _ = self.refresh_created_history() => {}
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return Ok(None),
                    _ => {}
                },
                _ = changed.changed() => {},
                session = sessions.next() => if session.is_none() { return Ok(None) },
            }
        }
        Ok(None)
    }

    /// Проверяет доступ и догружает предыдущую страницу в то же окно Core.
    pub async fn load_older(&self) -> Result<(), SectionReadError> {
        let services = self.services()?;
        let mut state = self.state.lock().await;
        services
            .source
            .verify_conversation_access(&services.sync, &self.owner, self.generation, self.scope)
            .await?;
        let window = services
            .source
            .load_older_history_rechecking_marker(
                &services.sync,
                &self.owner,
                self.generation,
                self.scope,
                state.window_id,
            )
            .await?;
        self.services()?;
        state.window_id = window.id;
        self.publish_change();
        Ok(())
    }

    /// Повторяет чтение текущей области и сверяет возможность обычной отправки.
    pub async fn refresh(&self) -> Result<(), SectionReadError> {
        let services = self.services()?;
        let mut state = self.state.lock().await;
        let window = services
            .source
            .refresh_history_newer(
                &services.sync,
                &self.owner,
                self.generation,
                self.scope,
                state.window_id,
            )
            .await?;
        let send_target = services
            .source
            .resolve_current_plain_send(&services.sync, &self.owner, self.generation, self.scope)
            .await
            .ok();
        self.services()?;
        state.window_id = window.id;
        state.send_target = send_target;
        self.publish_change();
        Ok(())
    }

    /// Передаёт ровно одну обычную строку в устойчивую очередь после повторной сверки темы.
    pub async fn send_text(&self, text: String) -> Result<String, SectionWriteError> {
        self.send_text_command(text, None).await
    }

    /// Отзывает маршрут и будит Kotlin, который ожидает следующий снимок.
    pub fn stop(&self) {
        self.closed.send_replace(true);
    }
}

impl ChatConversation {
    /// Проверяет назначение и записывает текст вместе с его сохранённой редакцией.
    async fn send_text_command(
        &self,
        text: String,
        draft: Option<(DraftVersion, &str)>,
    ) -> Result<String, SectionWriteError> {
        let services = self.services()?;
        let mut state = self.state.lock().await;
        let frozen = state
            .send_target
            .as_ref()
            .ok_or(SectionWriteError::Denied)?;
        let target = services
            .source
            .resolve_current_plain_send(&services.sync, &self.owner, self.generation, self.scope)
            .await?;
        self.services()?;
        if !target.same_destination(frozen) {
            state.send_target = Some(target);
            self.publish_change();
            return Err(SectionWriteError::Conflict);
        }
        let saved = services
            .sync
            .prepare_current_plain_send_with_draft(&target, text, draft)?;
        Ok(saved.public_id.to_string())
    }

    /// Отдаёт службы только для незакрытого маршрута рабочего профиля.
    fn services(&self) -> Result<Arc<ProfileServices>, SectionReadError> {
        if *self.closed.borrow() {
            return Err(SectionReadError::StaleSession);
        }
        self.profile
            .upgrade()
            .filter(|services| !*services.media_closed.borrow())
            .ok_or(SectionReadError::StaleSession)
    }

    /// После подтверждённого создания сверяет изменившийся край, не подменяя окно с явным маркером.
    async fn refresh_created_history(&self) -> Result<(), SectionReadError> {
        let services = self.services()?;
        let mut state = self.state.lock().await;
        let current = services.sync.refresh_history_window(
            &self.owner,
            self.generation,
            self.scope,
            state.window_id,
        )?;
        if current.is_some_and(|window| window.newer == HistoryEdge::Unchecked) {
            self.refresh_newer_edge(&services, &mut state).await?;
        }
        Ok(())
    }

    /// Сверяет неизвестный край через общий запрос Core по последней сохранённой строке.
    async fn refresh_newer_edge(
        &self,
        services: &ProfileServices,
        state: &mut ConversationState,
    ) -> Result<(), SectionReadError> {
        let window = services
            .source
            .refresh_history_newer(
                &services.sync,
                &self.owner,
                self.generation,
                self.scope,
                state.window_id,
            )
            .await?;
        self.services()?;
        state.window_id = window.id;
        Ok(())
    }

    /// Публикует изменения окна, даже если локальная догрузка не дала нового события Runtime.
    fn publish_change(&self) {
        self.changed
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    /// Читает очередь перед историей, чтобы квитанция не оставила дублированную строку.
    async fn snapshot(&self) -> Result<ChatConversationSnapshot, SectionReadError> {
        let services = self.services()?;
        let state = self.state.lock().await;
        let outbox = services
            .sync
            .outbox(&self.owner, self.generation, self.scope)?;
        let window = services
            .sync
            .refresh_history_window(&self.owner, self.generation, self.scope, state.window_id)?
            .ok_or(SectionReadError::Unavailable)?;
        let confirmed: HashMap<_, _> = window
            .messages
            .iter()
            .map(|message| (message.id, message))
            .collect();
        let actions_ready = !window.needs_refresh;
        let hidden_sources = HashMap::new();
        let sources = if actions_ready {
            &confirmed
        } else {
            &hidden_sources
        };
        let native_composer = state
            .send_target
            .as_ref()
            .is_some_and(CurrentPlainSendTarget::supports_reply);
        let mut rows: Vec<_> = window
            .messages
            .iter()
            .filter(|message| {
                !matches!(
                    message.body,
                    workspace_core::storage::MessageBody::KeyService { .. }
                )
            })
            .map(|message| {
                let author_id = message.metadata.author_id.map(|author| author.to_string());
                let deletion_pending = services.source.awaits_history_deletion(
                    &self.owner,
                    self.generation,
                    message.id,
                );
                let actions_available =
                    actions_ready && !deletion_pending && message.read_eligible();
                let markdown = message.body.markdown();
                let sticker_id = markdown
                    .and_then(workspace_core::messenger::sticker_reference::standalone_sticker_id);
                let (display_body, quotes) =
                    quotes::project_quotes(markdown, message.topic_id, sources);
                let (display_body, forwards) = message_actions::project_forwards(display_body);
                let (display_body, attachments) = media::project_attachments(
                    display_body,
                    actions_available && self.media_access.is_some(),
                );
                ChatMessageEntry {
                    id: message.id.to_string(),
                    call_id: match message.body {
                        workspace_core::storage::MessageBody::Call(id) => Some(id.to_string()),
                        _ => None,
                    },
                    body: markdown.map(str::to_owned),
                    sticker_id: sticker_id.map(|id| id.to_string()),
                    poll: polls::project_poll(message, actions_ready && !deletion_pending),
                    native_formatting: message.metadata.native_source == Some(true),
                    display_body,
                    quotes,
                    forwards,
                    attachments,
                    own: author_id.as_deref() == Some(self.owner.user_id.as_str()),
                    author_id,
                    sent_at: Some(message.metadata.created_at.as_str().into()),
                    updated_at: message
                        .metadata
                        .updated_at
                        .as_ref()
                        .map(|value| value.as_str().into()),
                    read: message.read,
                    starred: message.starred,
                    delivery: ChatMessageDelivery::Confirmed,
                    reactions: message.reactions.iter().map(ChatReaction::from).collect(),
                    can_reply: actions_available
                        && message
                            .body
                            .markdown()
                            .is_some_and(|text| !text.trim().is_empty())
                        && state.send_target.as_ref().is_some_and(|target| {
                            target.supports_reply()
                                && target.history_scope().topic_id == Some(message.topic_id)
                        }),
                    can_react: actions_available,
                    can_star: actions_available,
                    can_forward: actions_available
                        && markdown.is_some_and(message_actions::can_forward),
                    can_edit: actions_available
                        && sticker_id.is_none()
                        && is_text_only_edit_candidate(&self.owner, message),
                    can_delete: actions_available
                        && history_delete_target(&self.owner, self.scope, message).is_some(),
                    deletion_pending,
                }
            })
            .collect();
        rows.extend(
            outbox
                .into_iter()
                .filter(|entry| !confirmed.contains_key(&entry.snapshot.public_id))
                .map(|entry| {
                    let markdown = entry.snapshot.body.markdown();
                    let (display_body, quotes) =
                        quotes::project_quotes(markdown, entry.snapshot.topic_id, sources);
                    let (display_body, forwards) = message_actions::project_forwards(display_body);
                    let (display_body, attachments) =
                        media::project_attachments(display_body, true);
                    ChatMessageEntry {
                        id: entry.snapshot.public_id.to_string(),
                        call_id: None,
                        body: markdown.map(str::to_owned),
                        sticker_id: markdown
                            .and_then(
                                workspace_core::messenger::sticker_reference::standalone_sticker_id,
                            )
                            .map(|id| id.to_string()),
                        poll: None,
                        native_formatting: native_composer,
                        display_body,
                        quotes,
                        forwards,
                        attachments,
                        author_id: Some(self.owner.user_id.clone()),
                        own: true,
                        sent_at: None,
                        updated_at: None,
                        read: None,
                        starred: None,
                        reactions: Vec::new(),
                        can_reply: false,
                        can_react: false,
                        can_star: false,
                        can_forward: false,
                        can_edit: false,
                        can_delete: false,
                        deletion_pending: false,
                        delivery: match entry.status {
                            DeliveryStatus::Waiting => ChatMessageDelivery::Waiting,
                            DeliveryStatus::Sending => ChatMessageDelivery::Sending,
                            DeliveryStatus::Unknown => ChatMessageDelivery::Uncertain,
                            DeliveryStatus::Blocked(_) | DeliveryStatus::Rejected(_) => {
                                ChatMessageDelivery::Failed
                            }
                        },
                    }
                }),
        );
        self.services()?;
        Ok(ChatConversationSnapshot {
            rows,
            has_older: matches!(window.older, HistoryEdge::More(_)),
            has_newer: window.newer != HistoryEdge::End,
            stickers_available: native_composer,
            formatting_available: native_composer,
            polls_available: state
                .send_target
                .as_ref()
                .is_some_and(CurrentPlainSendTarget::poll_allowed),
            composer_available: state.send_target.is_some(),
            attachments_available: state.send_target.is_some() && self.media_access.is_some(),
            calls_available: services.call_device.is_some()
                && state
                    .send_target
                    .as_ref()
                    .is_some_and(CurrentPlainSendTarget::supports_reply),
        })
    }
}

impl From<OpenHistoryError> for SectionReadError {
    /// Передаёт отказ в доступе, пропавшую строку и ошибки синхронизации отдельно.
    fn from(error: OpenHistoryError) -> Self {
        match error {
            OpenHistoryError::Auth(error) => error.into(),
            OpenHistoryError::Sync(error) => error.into(),
            OpenHistoryError::AccessLost
            | OpenHistoryError::Source(SourceError::Unauthorized | SourceError::Forbidden) => {
                Self::Denied
            }
            OpenHistoryError::MessageMissing => Self::NotFound,
            OpenHistoryError::InvalidTarget => Self::InvalidInput,
            _ => Self::Unavailable,
        }
    }
}

impl From<SyncError> for SectionReadError {
    /// Передаёт ограничение сессии иначе, чем сбой чтения локальной базы.
    fn from(error: SyncError) -> Self {
        match error {
            SyncError::Auth(error) => error.into(),
            SyncError::Storage(_) => Self::Unavailable,
        }
    }
}

impl From<DirectSendError> for SectionWriteError {
    /// Показывает отказ Core при закрытой теме, отзыве доступа или требовании шифрования.
    fn from(error: DirectSendError) -> Self {
        match error {
            DirectSendError::Auth(error) => error.into(),
            DirectSendError::AccessLost
            | DirectSendError::EncryptionUnavailable
            | DirectSendError::TopicClosed
            | DirectSendError::Source(SourceError::Unauthorized | SourceError::Forbidden) => {
                Self::Denied
            }
            _ => Self::Unavailable,
        }
    }
}

impl From<PrepareSendError> for SectionWriteError {
    /// Различает неверный текст, изменённое назначение и ошибку очереди.
    fn from(error: PrepareSendError) -> Self {
        match error {
            PrepareSendError::Sync(error) => SectionReadError::from(error).into(),
            PrepareSendError::InvalidText | PrepareSendError::OpenQuoteCodeFence => {
                Self::InvalidInput
            }
            PrepareSendError::SourceChanged | PrepareSendError::IdCollision => Self::Conflict,
        }
    }
}
