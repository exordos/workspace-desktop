//! Передаёт общего менеджеру черновиков текст и отмечает фактически показанные сообщения.

use std::collections::HashSet;

use workspace_core::{
    messenger::read::{ReadError, visible_read_candidates},
    storage::DraftVersion,
};

use super::ChatConversation;
use crate::sections::{SectionReadError, SectionWriteError, parse_resource};

/// Редакция обычного текста для сохранения следующей версии или постановки в очередь.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatTextDraft {
    pub id: String,   // UUID локальной записи Core.
    pub version: u64, // Номер принятой версии.
    pub text: String, // Текст сохранённой редакции.
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Восстанавливает обычный текст подтверждённого разговора.
    pub async fn load_text_draft(&self) -> Result<Option<ChatTextDraft>, SectionReadError> {
        let services = self.services()?;
        let state = self.state.lock().await;
        self.services()?;
        let draft = match state.send_target.as_ref() {
            Some(target) => services.sync.read_current_text_draft(target),
            None => services
                .sync
                .read_cached_text_draft(&self.owner, self.generation, self.scope),
        }?;
        Ok(draft.map(|draft| ChatTextDraft {
            id: draft.id.to_string(),
            version: draft.version,
            text: draft.markdown,
        }))
    }

    /// Сохраняет обычный ввод с предыдущей версией. Core оставляет конфликтующую правку отдельно.
    pub async fn save_text_draft(
        &self,
        text: String,
        previous: Option<ChatTextDraft>,
    ) -> Result<ChatTextDraft, SectionWriteError> {
        let services = self.services()?;
        let state = self.state.lock().await;
        let target = state
            .send_target
            .as_ref()
            .ok_or(SectionWriteError::Denied)?;
        let previous = previous.as_ref().map(ChatTextDraft::revision).transpose()?;
        self.services()?;
        let revision = services
            .sync
            .save_current_text_draft(target, previous, text.clone())
            .map_err(SectionReadError::from)?;
        Ok(ChatTextDraft {
            id: revision.id.to_string(),
            version: revision.version,
            text,
        })
    }

    /// Принимает текст и очищает именно эту сохранённую версию вместе с записью очереди.
    pub async fn send_text_with_draft(
        &self,
        text: String,
        previous: ChatTextDraft,
    ) -> Result<String, SectionWriteError> {
        let revision = previous.revision()?;
        self.send_text_command(text, Some((revision, &previous.text)))
            .await
    }

    /// Передаёт Core только UUID непрочитанных строк, которые показал активный экран.
    pub async fn mark_visible_messages(
        &self,
        message_ids: Vec<String>,
    ) -> Result<(), SectionWriteError> {
        let services = self.services()?;
        let visible = message_ids
            .iter()
            .map(|id| parse_resource(id))
            .collect::<Result<HashSet<_>, _>>()?;
        if visible.is_empty() {
            return Ok(());
        }
        let state = self.state.lock().await;
        let window = services
            .sync
            .refresh_history_window(&self.owner, self.generation, self.scope, state.window_id)
            .map_err(SectionReadError::from)?
            .ok_or(SectionWriteError::Unavailable)?;
        self.services()?;
        // Очередь отметок живёт на executor профиля после завершения вызова Kotlin.
        let _executor = services.enter_realtime();
        for (boundary, seen) in visible_read_candidates(&window, &visible) {
            services.source.enqueue_read(
                services.sync.clone(),
                &self.owner,
                self.generation,
                boundary,
                seen,
            )?;
        }
        Ok(())
    }
}

impl ChatTextDraft {
    /// Принимает только UUID и положительную версию, пригодную для SQLite.
    pub(super) fn revision(&self) -> Result<DraftVersion, SectionWriteError> {
        if self.version == 0 || i64::try_from(self.version).is_err() {
            return Err(SectionWriteError::InvalidInput);
        }
        Ok(DraftVersion {
            id: parse_resource(&self.id)?,
            version: self.version,
        })
    }
}

impl From<ReadError> for SectionWriteError {
    /// Различает потерю доступа, неверный адрес и потерю подтверждения.
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::Auth(error) => error.into(),
            ReadError::Sync(error) => SectionReadError::from(error).into(),
            ReadError::History(error) => SectionReadError::from(error).into(),
            ReadError::InvalidInput => Self::InvalidInput,
            ReadError::Rejected | ReadError::Http(401 | 403) => Self::Denied,
            ReadError::Unknown | ReadError::Confirming => Self::UnknownOutcome,
            _ => Self::Unavailable,
        }
    }
}
