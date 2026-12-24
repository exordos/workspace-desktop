//! Выполняет действия над обычными подтверждёнными сообщениями открытой истории.

use workspace_core::{
    messenger::{
        message_actions::{DeleteError, MessageTarget, PlainEditError, history_delete_target},
        quick_reactions::{reaction_catalog, reaction_glyph},
        quote::SourceCheckError,
        reactions::{ReactionError, ReactionToggle},
        send::SendError,
    },
    runtime::SourceError,
    storage::{HistoryMessage, MessageReaction},
};

use super::{ChatConversation, quotes::UNKNOWN_QUOTE_AUTHOR};
use crate::sections::{SectionReadError, SectionWriteError, parse_resource};

/// Подтверждённая реакция в текущем снимке истории.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatReaction {
    pub emoji: String, // Каноническое имя для следующего вызова Core.
    pub glyph: String, // Обозначение эмодзи для отображения.
    pub count: u32,    // Подтверждённое число реакций.
    pub is_own: bool,  // Реакция была выбрана текущим пользователем.
}

impl From<&MessageReaction> for ChatReaction {
    /// Использует отображение Core и переносит серверный счётчик.
    fn from(reaction: &MessageReaction) -> Self {
        Self {
            emoji: reaction.emoji.clone(),
            glyph: reaction_glyph(&reaction.emoji).into_owned(),
            count: reaction.count,
            is_own: reaction.is_own,
        }
    }
}

/// Подтверждённое сервером изменение реакции текущего пользователя.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ChatReactionToggle {
    Added,   // Сервер подтвердил установку.
    Removed, // Сервер подтвердил снятие.
}

/// Реакция общего набора, доступная пользователю в меню.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatReactionOption {
    pub emoji: String, // Каноническое имя, которое принимает переключение реакции.
    pub glyph: String, // Глиф из общего каталога, который может показать Android.
}

/// Возвращает набор реакций из того же каталога, что используют другие клиенты.
#[uniffi::export]
pub fn chat_quick_reactions() -> Vec<ChatReactionOption> {
    reaction_catalog()
        .into_iter()
        .map(|(emoji, glyph)| ChatReactionOption {
            emoji: emoji.into(),
            glyph: glyph.into(),
        })
        .collect()
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Снова подтверждает оригинал в той же теме и ставит ответ в устойчивую очередь.
    pub async fn reply_text(
        &self,
        message_id: String,
        text: String,
    ) -> Result<String, SectionWriteError> {
        let services = self.services()?;
        let (original, _) = self.message_action_target(&message_id).await?;
        let mut state = self.state.lock().await;
        let expected = state
            .send_target
            .as_ref()
            .ok_or(SectionWriteError::Denied)?;
        let target = services
            .source
            .resolve_current_plain_send(&services.sync, &self.owner, self.generation, self.scope)
            .await?;
        self.services()?;
        if !target.same_destination(expected) {
            state.send_target = Some(target);
            self.publish_change();
            return Err(SectionWriteError::Conflict);
        }
        let scope = target.history_scope();
        if !target.supports_reply() || scope.topic_id != Some(original.topic_id) {
            return Err(SectionWriteError::Denied);
        }
        let source = services
            .source
            .verify_plain_reply(
                &services.sync,
                &self.owner,
                self.generation,
                scope,
                original.message_id,
            )
            .await?;
        let author = match source.author_id() {
            Some(id) => services
                .source
                .reference_user_profile(&services.sync, &self.owner, self.generation, id)
                .await
                .ok()
                .flatten()
                .map(|profile| profile.display_name),
            None => None,
        };
        self.services()?;
        services
            .auth
            .with_confirmed_generation(&self.owner, self.generation, || ())?;
        let author = author
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(UNKNOWN_QUOTE_AUTHOR);
        let queued = services
            .sync
            .prepare_current_plain_reply(&target, text, None, &source, author)?;
        Ok(queued.public_id.to_string())
    }

    /// Перечитывает принадлежность сообщения теме и подтверждает переключение реакции.
    pub async fn toggle_reaction(
        &self,
        message_id: String,
        emoji: String,
    ) -> Result<ChatReactionToggle, SectionWriteError> {
        let services = self.services()?;
        let (target, _) = self.message_action_target(&message_id).await?;
        let change = services
            .source
            .toggle_markdown_message_reaction(
                &services.auth,
                &services.sync,
                &self.owner,
                self.generation,
                target,
                &emoji,
            )
            .await?;
        self.services()?;
        Ok(match change {
            ReactionToggle::Added => ChatReactionToggle::Added,
            ReactionToggle::Removed => ChatReactionToggle::Removed,
        })
    }

    /// Правит своё обычное сообщение, если открытая редакция всё ещё совпадает с историей.
    pub async fn edit_text_message(
        &self,
        message_id: String,
        expected_body: String,
        expected_updated_at: Option<String>,
        text: String,
    ) -> Result<(), SectionWriteError> {
        let services = self.services()?;
        let (target, row) = self.message_action_target(&message_id).await?;
        if row.body.markdown() != Some(expected_body.as_str())
            || row.metadata.updated_at.as_ref().map(|value| value.as_str())
                != expected_updated_at.as_deref()
        {
            return Err(SectionWriteError::Conflict);
        }
        services
            .source
            .edit_text_only_message(
                &services.sync,
                &self.owner,
                self.generation,
                target,
                &row,
                &text,
            )
            .await?;
        self.services()?;
        Ok(())
    }

    /// Поручает Core удалить свою подтверждённую строку и дождаться серверной квитанции.
    pub async fn delete_text_message(&self, message_id: String) -> Result<(), SectionWriteError> {
        let services = self.services()?;
        let (_, row) = self.message_action_target(&message_id).await?;
        let target = history_delete_target(&self.owner, self.scope, &row)
            .ok_or(SectionWriteError::Denied)?;
        let result = services
            .source
            .delete_history_message(&services.auth, &self.owner, self.generation, target, || {
                !*self.closed.borrow()
            })
            .await;
        self.services()?;
        self.publish_change();
        result.map_err(Into::into)
    }
}

impl ChatConversation {
    /// Находит обычную строку в актуальном окне текущего входа.
    pub(super) async fn message_action_target(
        &self,
        id: &str,
    ) -> Result<(MessageTarget, HistoryMessage), SectionWriteError> {
        let message_id = parse_resource(id)?;
        let services = self.services()?;
        let state = self.state.lock().await;
        let row = services
            .sync
            .refresh_history_window(&self.owner, self.generation, self.scope, state.window_id)
            .map_err(SectionReadError::from)?
            .filter(|window| !window.needs_refresh)
            .and_then(|window| {
                window
                    .messages
                    .into_iter()
                    .find(|row| row.id == message_id && row.read_eligible())
            })
            .ok_or(SectionWriteError::NotFound)?;
        self.services()?;
        Ok((
            MessageTarget {
                scope: self.scope,
                topic_id: row.topic_id,
                message_id,
            },
            row,
        ))
    }
}

impl From<SourceCheckError> for SectionWriteError {
    /// Передаёт отказ сверки цитаты без исходных сетевых данных.
    fn from(error: SourceCheckError) -> Self {
        match error {
            SourceCheckError::Missing => Self::NotFound,
            SourceCheckError::Changed => Self::Conflict,
            SourceCheckError::Unavailable => Self::Unavailable,
        }
    }
}

impl From<ReactionError> for SectionWriteError {
    /// Различает неподходящий эмодзи, запрет и текущую обработку реакции.
    fn from(error: ReactionError) -> Self {
        match error {
            ReactionError::Auth(error) => error.into(),
            ReactionError::History(error) => SectionReadError::from(error).into(),
            ReactionError::InvalidInput => Self::InvalidInput,
            ReactionError::Pending => Self::Conflict,
            ReactionError::Rejected(401 | 403)
            | ReactionError::Source(SourceError::Unauthorized | SourceError::Forbidden) => {
                Self::Denied
            }
            ReactionError::Rejected(404) => Self::NotFound,
            _ => Self::Unavailable,
        }
    }
}

impl From<PlainEditError> for SectionWriteError {
    /// Различает конфликт редакции, неподдерживаемый тип и неизвестный ответ.
    fn from(error: PlainEditError) -> Self {
        match error {
            PlainEditError::Auth(error) => error.into(),
            PlainEditError::History(error) => SectionReadError::from(error).into(),
            PlainEditError::Sync(error) => SectionReadError::from(error).into(),
            PlainEditError::Target(error) => error.into(),
            PlainEditError::Stale => Self::Conflict,
            PlainEditError::InvalidText | PlainEditError::Send(SendError::InvalidInput) => {
                Self::InvalidInput
            }
            PlainEditError::Unavailable
            | PlainEditError::Send(
                SendError::Rejected(401 | 403) | SendError::EncryptionUnavailable,
            ) => Self::Denied,
            PlainEditError::Send(SendError::Unknown) => Self::UnknownOutcome,
            PlainEditError::Send(SendError::Rejected(404)) => Self::NotFound,
            _ => Self::Unavailable,
        }
    }
}

impl From<DeleteError> for SectionWriteError {
    /// Сохраняет сигнал ожидания истории и однозначный отказ сервера.
    fn from(error: DeleteError) -> Self {
        match error {
            DeleteError::Auth(error) => error.into(),
            DeleteError::InvalidTarget => Self::InvalidInput,
            DeleteError::MessageUnavailable => Self::NotFound,
            DeleteError::AwaitingHistory | DeleteError::Unknown => Self::UnknownOutcome,
            DeleteError::NotAuthor
            | DeleteError::Unsupported
            | DeleteError::Forbidden
            | DeleteError::AccessLost
            | DeleteError::Rejected(401 | 403)
            | DeleteError::MutationRejected => Self::Denied,
            _ => Self::Unavailable,
        }
    }
}
