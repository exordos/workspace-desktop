//! Передаёт Kotlin историю лички или темы и очередь обычных сообщений Core.

use std::{
    collections::HashSet,
    sync::{Arc, Weak},
};

use futures::StreamExt;
use tokio::sync::{Mutex, broadcast, watch};
use workspace_core::{
    context::{OwnerContext as CoreOwner, SessionGeneration},
    messenger::{
        history::OpenHistoryError,
        send::{CurrentPlainSendTarget, DirectSendError},
    },
    runtime::SourceError,
    storage::{DeliveryStatus, HistoryEdge, HistoryScope},
    sync::{PrepareSendError, SyncError, SyncUpdate},
};

use crate::{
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
    pub id: String,                    // Публичный UUID размещения.
    pub body: Option<String>,          // Открытый Markdown. None для защищённого или иного формата.
    pub author_id: Option<String>,     // UUID автора, если сервер его указал.
    pub own: bool,                     // Автор совпадает с текущим пользователем.
    pub sent_at: Option<String>,       // Серверное время, если сообщение уже подтверждено.
    pub delivery: ChatMessageDelivery, // Статус доставки и сверки в Core.
}

/// Подтверждённое окно и исходящая очередь текущего разговора.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatConversationSnapshot {
    pub rows: Vec<ChatMessageEntry>, // Видимые строки по порядку, без дублей очереди и истории.
    pub has_older: bool,             // Сервер подтвердил доступность предыдущей страницы.
    pub composer_available: bool,    // Согласовано отправлять обычный текст в текущем назначении.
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
        let saved = services.sync.prepare_current_plain_send(&target, text)?;
        Ok(saved.public_id.to_string())
    }

    /// Отзывает маршрут и будит Kotlin, который ожидает следующий снимок.
    pub fn stop(&self) {
        self.closed.send_replace(true);
    }
}

impl ChatConversation {
    /// Отдаёт службы только для незакрытого маршрута рабочего профиля.
    fn services(&self) -> Result<Arc<ProfileServices>, SectionReadError> {
        if *self.closed.borrow() {
            return Err(SectionReadError::StaleSession);
        }
        self.profile.upgrade().ok_or(SectionReadError::StaleSession)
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
        let confirmed: HashSet<_> = window.messages.iter().map(|message| message.id).collect();
        let mut rows: Vec<_> = window
            .messages
            .into_iter()
            .filter(|message| {
                !matches!(
                    message.body,
                    workspace_core::storage::MessageBody::KeyService { .. }
                )
            })
            .map(|message| {
                let author_id = message.metadata.author_id.map(|author| author.to_string());
                ChatMessageEntry {
                    id: message.id.to_string(),
                    body: message.body.markdown().map(str::to_owned),
                    own: author_id.as_deref() == Some(self.owner.user_id.as_str()),
                    author_id,
                    sent_at: Some(message.metadata.created_at.as_str().into()),
                    delivery: ChatMessageDelivery::Confirmed,
                }
            })
            .collect();
        rows.extend(
            outbox
                .into_iter()
                .filter(|entry| !confirmed.contains(&entry.snapshot.public_id))
                .map(|entry| ChatMessageEntry {
                    id: entry.snapshot.public_id.to_string(),
                    body: entry.snapshot.body.markdown().map(str::to_owned),
                    author_id: Some(self.owner.user_id.clone()),
                    own: true,
                    sent_at: None,
                    delivery: match entry.status {
                        DeliveryStatus::Waiting => ChatMessageDelivery::Waiting,
                        DeliveryStatus::Sending => ChatMessageDelivery::Sending,
                        DeliveryStatus::Unknown => ChatMessageDelivery::Uncertain,
                        DeliveryStatus::Blocked(_) | DeliveryStatus::Rejected(_) => {
                            ChatMessageDelivery::Failed
                        }
                    },
                }),
        );
        self.services()?;
        Ok(ChatConversationSnapshot {
            rows,
            has_older: matches!(window.older, HistoryEdge::More(_)),
            composer_available: state.send_target.is_some(),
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
