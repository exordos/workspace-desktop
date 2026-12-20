//! Готовит карточку обычной цитаты и открывает оригинал в той же теме.

use workspace_core::{
    messenger::quote::{self, Block},
    storage::HistoryScope,
};

use super::{
    MobileHistoryError, MobileHistoryRow, MobileHistorySubscription, Worker,
    message_actions::MessageAction,
};

/// Обычная ссылка в начале ответа, отделённая от исходного текста сообщения.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileQuoteHeader {
    pub source_id: String,        // Публичный UUID исходного сообщения.
    pub author: String,           // Подпись ссылки для случая, когда автора нельзя показать.
    pub fragment: Option<String>, // Сохранённое выделение из сообщения, если есть.
    pub answer: String,           // Оставшийся текст после ссылки.
}

impl MobileQuoteHeader {
    /// Отделяет одну ведущую цитату. Сложные сообщения сохраняют исходное представление.
    pub(super) fn from_markdown(markdown: &str) -> Option<Self> {
        let blocks = quote::blocks(markdown);
        let (reference, answer) = match blocks.as_slice() {
            [Block::Quote(reference), Block::Text(answer)] => (reference, *answer),
            [Block::Quote(reference)] => (reference, ""),
            _ => return None,
        };
        Some(Self {
            source_id: reference.message_id.to_string(),
            author: reference.author.clone(),
            fragment: reference.fragment.clone(),
            answer: answer.to_owned(),
        })
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Передаёт точный адрес оригинала в Rust-поток текущего окна.
    pub async fn open_quote_source(
        &self,
        source_id: String,
        quoted_id: Option<String>,
    ) -> Result<MobileHistoryRow, MobileHistoryError> {
        self.queue_message_action(|reply| MessageAction::OpenQuote {
            source_id,
            quoted_id,
            reply,
        })
        .await
    }
}

impl Worker {
    /// Показывает оригинал подтверждённой цитаты или текущего ввода в той же теме.
    pub(super) async fn open_quote(
        &self,
        source_id: &str,
        quoted_id: Option<&str>,
    ) -> Result<MobileHistoryRow, MobileHistoryError> {
        let id = source_id
            .parse()
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
        let scope = self.quote_scope(source_id, quoted_id)?;
        if let Ok((_, original)) = self.message_action_target(source_id)
            && original.topic_id == scope.topic_id.unwrap_or_default()
            && let Some(row) = self.visible_original(&original)
        {
            return Ok(row);
        }
        let address = &self.address;
        let original = self
            .services
            .source
            .load_quote_original(
                &self.services.sync,
                &address.owner,
                address.generation,
                scope,
                id,
            )
            .await
            .map_err(|error| {
                log::debug!("mobile_history event=quote_original_unavailable reason={error}");
                MobileHistoryError::MessageUnavailable
            })?;
        if self.quote_scope(source_id, quoted_id)? != scope {
            return Err(MobileHistoryError::MessageUnavailable);
        }
        self.visible_original(&original)
            .ok_or(MobileHistoryError::MessageUnavailable)
    }

    /// Для принятой цитаты берёт фактическую тему её строки, для поля — подтверждённую тему отправки.
    pub(super) fn quote_scope(
        &self,
        source_id: &str,
        quoted_id: Option<&str>,
    ) -> Result<HistoryScope, MobileHistoryError> {
        let address = &self.address;
        address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        if let Some(quoted_id) = quoted_id {
            let (_, quoted) = self.message_action_target(quoted_id)?;
            if quoted.metadata.native_source == Some(false)
                || quoted
                    .body
                    .markdown()
                    .and_then(MobileQuoteHeader::from_markdown)
                    .is_none_or(|quote| quote.source_id != source_id)
            {
                return Err(MobileHistoryError::MessageUnavailable);
            }
            return Ok(HistoryScope {
                stream_id: quoted.stream_id,
                topic_id: Some(quoted.topic_id),
            });
        }
        let composer = self.composer.lock().unwrap();
        if composer.closed {
            return Err(MobileHistoryError::Closed);
        }
        let target = composer
            .target
            .as_ref()
            .filter(|target| target.supports_reply())
            .ok_or(MobileHistoryError::ComposerUnavailable)?;
        let scope = target.history_scope();
        let in_window = self
            .message_action_target(source_id)
            .is_ok_and(|(_, row)| Some(row.topic_id) == scope.topic_id);
        let in_draft = || {
            self.services
                .sync
                .read_current_text_draft(target)
                .ok()
                .flatten()
                .is_some_and(|draft| {
                    workspace_core::storage::single_whole_reply(&draft)
                        .is_some_and(|reply| reply.message_id.to_string() == source_id)
                })
        };
        if in_window || in_draft() {
            Ok(scope)
        } else {
            Err(MobileHistoryError::MessageUnavailable)
        }
    }

    /// Не отдаёт защищённый или внешний оригинал в обычное превью.
    fn visible_original(
        &self,
        original: &workspace_core::storage::HistoryMessage,
    ) -> Option<MobileHistoryRow> {
        if original.metadata.native_source == Some(false) {
            return None;
        }
        MobileHistoryRow::confirmed(original, &self.address)
    }
}
