//! Выполняет действия над обычными подтверждёнными сообщениями открытой истории.

use workspace_core::{
    messenger::{
        forward::{
            ForwardOrigin, MAX_FORWARD_DEPTH, ProtectedForwardError, can_forward_markdown,
            contains_protected_snapshot, forward_spans,
        },
        message_actions::{
            DeleteError, MessageTarget, PlainEditError, StarError, history_delete_target,
        },
        quick_reactions::{
            QuickReactionUsage, canonical_reaction_name, reaction_catalog, reaction_glyph,
        },
        quote::SourceCheckError,
        reactions::{ReactionError, ReactionToggle},
        send::SendError,
    },
    runtime::SourceError,
    storage::{HistoryMessage, HistoryScope, MessageReaction},
};

use super::{ChatConversation, quotes::UNKNOWN_QUOTE_AUTHOR};
use crate::sections::{SectionReadError, SectionWriteError, parse_resource};

/// Обычная карточка пересылки без исходной ссылки и защищённых полей.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatForwardEntry {
    pub author: Option<String>, // Подпись доступного обычного снимка.
    pub source: Option<String>, // Название исходного канала, если снимок его содержит.
    pub body: Option<String>,   // Обычное тело. None оставляет локализованную заглушку.
}

/// Выделяет обычные карточки, удаляя служебные ссылки и закрытые снимки из текста.
pub(super) fn project_forwards(body: Option<String>) -> (Option<String>, Vec<ChatForwardEntry>) {
    let Some(markdown) = body.as_deref() else {
        return (body, Vec::new());
    };
    let mut text = String::new();
    let mut offset = 0;
    let mut cards = Vec::new();
    for span in forward_spans(markdown) {
        text.push_str(&markdown[offset..span.range.start]);
        offset = span.range.end;
        let visible = span.reference.filter(|reference| {
            !contains_protected_snapshot(&reference.snapshot, MAX_FORWARD_DEPTH - 1)
        });
        cards.push(ChatForwardEntry {
            author: visible.as_ref().map(|reference| reference.author.clone()),
            source: visible
                .as_ref()
                .and_then(|reference| reference.source.as_ref())
                .map(|source| source.label.clone()),
            body: visible
                .filter(|reference| forward_spans(&reference.snapshot).is_empty())
                .map(|reference| reference.snapshot),
        });
    }
    if cards.is_empty() {
        return (body, cards);
    }
    text.push_str(&markdown[offset..]);
    let text = text.trim();
    ((!text.is_empty()).then(|| text.to_owned()), cards)
}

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

/// Возвращает базовые быстрые реакции Core с именами, которые принимает переключение.
#[uniffi::export]
pub fn chat_default_quick_reactions() -> Vec<ChatReactionOption> {
    QuickReactionUsage::default()
        .ranked()
        .into_iter()
        .map(|glyph| ChatReactionOption {
            emoji: canonical_reaction_name(&glyph).into_owned(),
            glyph,
        })
        .collect()
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Ставит или снимает личную звёздочку на подтверждённой строке открытой истории.
    pub async fn set_message_star(
        &self,
        message_id: String,
        starred: bool,
    ) -> Result<(), SectionWriteError> {
        let services = self.services()?;
        let (target, _) = self.message_action_target(&message_id).await?;
        services
            .source
            .set_message_star(
                &services.auth,
                &services.sync,
                &self.owner,
                self.generation,
                target,
                starred,
            )
            .await?;
        self.services()?;
        self.publish_change();
        Ok(())
    }

    /// Ставит одно обычное подтверждённое сообщение в очередь выбранной темы того же владельца.
    pub async fn forward_message(
        &self,
        message_id: String,
        target_stream_id: String,
        target_topic_id: Option<String>,
    ) -> Result<String, SectionWriteError> {
        let services = self.services()?;
        let (target, row) = self.message_action_target(&message_id).await?;
        if !row.body.markdown().is_some_and(can_forward) {
            return Err(SectionWriteError::Denied);
        }
        let stream_id = parse_resource(&target_stream_id)?;
        let topic_id = target_topic_id.as_deref().map(parse_resource).transpose()?;
        let catalog = services.catalog.subscribe();
        let (chat, author) = {
            let lists = catalog.borrow();
            let chats = lists
                .get(&self.owner)
                .filter(|list| list.generation == self.generation)
                .and_then(|list| list.chats.as_deref())
                .ok_or(SectionWriteError::Unavailable)?;
            let selected = chats
                .iter()
                .find(|chat| chat.id == stream_id)
                .filter(|chat| chat.can_offer_forward_target())
                .ok_or(SectionWriteError::NotFound)?;
            if !topic_id.map_or(selected.direct, |id| {
                selected
                    .topics
                    .iter()
                    .any(|topic| topic.id == id && !topic.metadata.is_done)
            }) {
                return Err(SectionWriteError::NotFound);
            }
            let chat = chats
                .iter()
                .find(|chat| chat.id == target.scope.stream_id)
                .map(|chat| chat.name.clone())
                .unwrap_or_default();
            let author = chats
                .iter()
                .find(|chat| {
                    chat.direct
                        && chat.metadata.direct_peer_id.is_some()
                        && chat.metadata.direct_peer_id == row.metadata.author_id
                })
                .map(|chat| chat.name.clone())
                .unwrap_or_default();
            (chat, author)
        };
        self.services()?;
        let origin = ForwardOrigin {
            scope: HistoryScope {
                stream_id: target.scope.stream_id,
                topic_id: Some(target.topic_id),
            },
            message_id: target.message_id,
            author,
            chat,
        };
        let sent = services
            .source
            .prepare_plain_message_forward(
                &services.sync,
                &self.owner,
                self.generation,
                &origin,
                HistoryScope {
                    stream_id,
                    topic_id,
                },
                || {
                    let profile_open = services.media_closed.borrow();
                    let route_open = self.closed.borrow();
                    (!*profile_open && !*route_open).then_some((profile_open, route_open))
                },
            )
            .await?;
        Ok(sent.public_id.to_string())
    }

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

/// Разрешает только обычный снимок без защищённых фрагментов и неподдерживаемых файлов.
pub(super) fn can_forward(text: &str) -> bool {
    can_forward_markdown(text) && !contains_protected_snapshot(text, MAX_FORWARD_DEPTH - 1)
}

impl From<StarError> for SectionWriteError {
    /// Сохраняет подтверждённый отказ, конфликт или потерю сессии из Core.
    fn from(error: StarError) -> Self {
        match error {
            StarError::Auth(error) => error.into(),
            StarError::Sync(error) => SectionReadError::from(error).into(),
            StarError::InvalidTarget | StarError::Rejected(404) => Self::NotFound,
            StarError::Pending => Self::Conflict,
            StarError::Rejected(401 | 403)
            | StarError::Source(SourceError::Unauthorized | SourceError::Forbidden) => Self::Denied,
            _ => Self::Unavailable,
        }
    }
}

impl From<ProtectedForwardError> for SectionWriteError {
    /// Переносит проверку источника, назначения и приём в устойчивую очередь.
    fn from(error: ProtectedForwardError) -> Self {
        match error {
            ProtectedForwardError::Source(error) => error.into(),
            ProtectedForwardError::Destination(error) => error.into(),
            ProtectedForwardError::Queue(error) => error.into(),
            ProtectedForwardError::Session(error) => SectionReadError::from(error).into(),
            ProtectedForwardError::InvalidSource => Self::Denied,
            ProtectedForwardError::TooLong => Self::InvalidInput,
            ProtectedForwardError::RouteClosed => Self::StaleSession,
        }
    }
}

impl ChatConversation {
    /// Находит обычную строку в актуальном окне текущего входа.
    pub(super) async fn message_action_target(
        &self,
        id: &str,
    ) -> Result<(MessageTarget, HistoryMessage), SectionWriteError> {
        self.scoped_action_target(id, HistoryMessage::read_eligible)
            .await
    }

    /// Находит подтверждённое размещение требуемого формата под тем же доступом к окну.
    pub(super) async fn scoped_action_target(
        &self,
        id: &str,
        accepts: fn(&HistoryMessage) -> bool,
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
                    .find(|row| row.id == message_id && accepts(row))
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
