//! Связывает команды экрана с подтверждёнными строками истории и действиями Core.

use tokio::sync::oneshot;
use workspace_core::{
    messenger::{
        history::OpenHistoryError,
        message_actions::{MessageTarget, PlainEditError},
        reactions::{ReactionError, ReactionToggle},
        send::{DirectSendError, SendError},
    },
    storage::{HistoryMessage, MessageReaction},
    sync::SyncError,
};

use super::{MobileHistoryDelivery, MobileHistoryError, MobileHistoryStatus, Worker};

/// Число реакций по одному эмодзи и выбор текущего пользователя.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileMessageReaction {
    pub emoji: String, // Имя эмодзи, с которым Core переключает реакцию.
    pub count: u32,    // Число пользователей с этой реакцией.
    pub is_own: bool,  // Текущий пользователь поставил реакцию.
}

impl From<&MessageReaction> for MobileMessageReaction {
    /// Переносит уже проверенный счётчик Core в снимок экрана.
    fn from(reaction: &MessageReaction) -> Self {
        Self {
            emoji: reaction.emoji.clone(),
            count: reaction.count,
            is_own: reaction.is_own,
        }
    }
}

/// Результат подтверждённого переключения реакции текущего пользователя.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileReactionToggle {
    Added,   // Сервер подтвердил добавление.
    Removed, // Сервер подтвердил снятие.
}

/// Действие над сообщением, ожидающее в рабочем потоке открытой истории.
pub(super) enum MessageAction {
    ToggleReaction {
        message_id: String, // Публичный UUID строки из снимка.
        emoji: String,      // Ключ эмодзи для Core.
        reply: oneshot::Sender<Result<MobileReactionToggle, MobileHistoryError>>, // Подтверждение Core.
    },
    EditText {
        message_id: String,                  // Публичный UUID строки из снимка.
        expected_body: String,               // Текст, который открыл редактор.
        expected_updated_at: Option<String>, // Версия правки из открытого снимка.
        markdown: String,                    // Новый открытый текст.
        reply: oneshot::Sender<Result<(), MobileHistoryError>>, // Подтверждение Core.
    },
}

impl Worker {
    /// Ищет только показанную серверную строку этого окна и перечитывает её из Core.
    fn message_action_target(
        &self,
        id: &str,
    ) -> Result<(MessageTarget, HistoryMessage), MobileHistoryError> {
        let address = &self.address;
        address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let message_id = id.parse().map_err(|_| MobileHistoryError::InvalidMessage)?;
        let snapshot = self.updates.borrow();
        if snapshot.status != MobileHistoryStatus::Ready
            || !snapshot
                .rows
                .iter()
                .any(|row| row.id == id && row.delivery == MobileHistoryDelivery::Confirmed)
        {
            return Err(MobileHistoryError::MessageUnavailable);
        }
        drop(snapshot);
        let window = self
            .window
            .as_ref()
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let sync = &self.services.sync;
        let window = sync
            .refresh_history_window(&address.owner, address.generation, address.scope, window.id)
            .map_err(sync_action_error)?
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let message =
            if let Some(message) = window.messages.into_iter().find(|row| row.id == message_id) {
                Some(message)
            } else if self.known_outgoing.contains(id) {
                // Подтверждённая исходящая строка может быть добавлена за краем окна.
                sync.confirmed_outgoing(
                    &address.owner,
                    address.generation,
                    address.scope,
                    &[message_id],
                )
                .map_err(sync_action_error)?
                .into_iter()
                .next()
            } else {
                None
            };
        let message = message
            .filter(|row| row.body.markdown().is_some())
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let target = MessageTarget {
            scope: address.scope,
            topic_id: message.topic_id,
            message_id,
        };
        Ok((target, message))
    }

    /// Выполняет одно действие и возвращает точный итог владельцу открытого окна.
    pub(super) async fn apply_message_action(&self, action: MessageAction) {
        match action {
            MessageAction::ToggleReaction {
                message_id,
                emoji,
                reply,
            } => {
                let result = self.toggle_reaction(&message_id, &emoji).await;
                let _ = reply.send(result);
            }
            MessageAction::EditText {
                message_id,
                expected_body,
                expected_updated_at,
                markdown,
                reply,
            } => {
                let result = self
                    .edit_text(
                        &message_id,
                        &expected_body,
                        expected_updated_at.as_deref(),
                        &markdown,
                    )
                    .await;
                let _ = reply.send(result);
            }
        }
    }

    /// Переключает реакцию штатной операцией Core для фактической темы сообщения.
    async fn toggle_reaction(
        &self,
        id: &str,
        emoji: &str,
    ) -> Result<MobileReactionToggle, MobileHistoryError> {
        let (target, _) = self.message_action_target(id)?;
        let address = &self.address;
        self.services
            .source
            .toggle_markdown_message_reaction(
                &self.auth,
                &self.services.sync,
                &address.owner,
                address.generation,
                target,
                emoji,
            )
            .await
            .map(|result| match result {
                ReactionToggle::Added => MobileReactionToggle::Added,
                ReactionToggle::Removed => MobileReactionToggle::Removed,
            })
            .map_err(|error| match error {
                ReactionError::Auth(_) => MobileHistoryError::SessionUnavailable,
                ReactionError::History(error) => history_action_error(error),
                ReactionError::Pending => MobileHistoryError::ActionBusy,
                ReactionError::InvalidInput => MobileHistoryError::MessageUnavailable,
                ReactionError::Rejected(403 | 404) => MobileHistoryError::MessageUnavailable,
                _ => MobileHistoryError::ActionFailed,
            })
    }

    /// Сверяет версию видимого редактора и передаёт исходник операции Core.
    async fn edit_text(
        &self,
        id: &str,
        expected_body: &str,
        expected_updated_at: Option<&str>,
        markdown: &str,
    ) -> Result<(), MobileHistoryError> {
        let (target, expected) = self.message_action_target(id)?;
        if expected.body.markdown() != Some(expected_body)
            || expected
                .metadata
                .updated_at
                .as_ref()
                .map(|time| time.as_str())
                != expected_updated_at
        {
            return Err(MobileHistoryError::StaleMessage);
        }
        let address = &self.address;
        self.services
            .source
            .edit_plain_message(
                &self.services.sync,
                &address.owner,
                address.generation,
                target,
                &expected,
                markdown,
            )
            .await
            .map_err(|error| match error {
                PlainEditError::Auth(_) | PlainEditError::Target(DirectSendError::Auth(_)) => {
                    MobileHistoryError::SessionUnavailable
                }
                PlainEditError::Unavailable
                | PlainEditError::Target(
                    DirectSendError::EncryptionUnavailable | DirectSendError::TopicClosed,
                ) => MobileHistoryError::EditUnavailable,
                PlainEditError::Target(
                    DirectSendError::AccessLost | DirectSendError::TopicUnavailable,
                ) => MobileHistoryError::ConversationUnavailable,
                PlainEditError::Stale => MobileHistoryError::StaleMessage,
                PlainEditError::InvalidText => MobileHistoryError::InvalidMessage,
                PlainEditError::History(error) => history_action_error(error),
                PlainEditError::Send(SendError::Unknown) => MobileHistoryError::ActionUnconfirmed,
                PlainEditError::Send(SendError::Rejected(403 | 404)) => {
                    MobileHistoryError::MessageUnavailable
                }
                PlainEditError::Sync(error) => sync_action_error(error),
                _ => MobileHistoryError::ActionFailed,
            })
    }
}

/// Сохраняет границу потерянной сессии из локального чтения Core.
fn sync_action_error(error: SyncError) -> MobileHistoryError {
    match error {
        SyncError::Auth(_) => MobileHistoryError::SessionUnavailable,
        _ => MobileHistoryError::ActionFailed,
    }
}

/// Переводит отказ Core в состояние самой строки или её разговора.
fn history_action_error(error: OpenHistoryError) -> MobileHistoryError {
    match error {
        OpenHistoryError::Auth(_) => MobileHistoryError::SessionUnavailable,
        OpenHistoryError::AccessLost => MobileHistoryError::ConversationUnavailable,
        OpenHistoryError::MessageMissing | OpenHistoryError::StaleWindow => {
            MobileHistoryError::MessageUnavailable
        }
        _ => MobileHistoryError::ActionFailed,
    }
}
