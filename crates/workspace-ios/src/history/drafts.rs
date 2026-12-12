//! Передаёт экрану обычный черновик и точную версию для записи очереди Core.

use workspace_core::{
    messenger::send::CurrentPlainSendTarget,
    storage::{DraftVersion, single_whole_reply},
};

use super::{MobileHistoryError, MobileHistorySubscription};

/// Снимок текста для поля ввода и последующей отправки.
#[derive(uniffi::Record)]
pub struct MobileTextDraft {
    pub markdown: String,                // Текст с исходными пробелами и переносами.
    pub version: MobileTextDraftVersion, // UUID и версия этого текста в базе.
    pub reply_source: Option<String>,    // UUID оригинала в черновике ответа.
}

/// Локальная версия, которую передаёт поле ввода при изменении или отправке.
#[derive(uniffi::Record)]
pub struct MobileTextDraftVersion {
    pub id: String,   // UUID локальной записи.
    pub version: u64, // Номер изменения в пределах этой записи.
}

impl From<DraftVersion> for MobileTextDraftVersion {
    /// Переводит UUID в строковый формат UniFFI.
    fn from(version: DraftVersion) -> Self {
        Self {
            id: version.id.to_string(),
            version: version.version,
        }
    }
}

impl TryFrom<MobileTextDraftVersion> for DraftVersion {
    type Error = MobileHistoryError;

    /// Проверяет формат идентификатора до передачи версии в Core.
    fn try_from(version: MobileTextDraftVersion) -> Result<Self, Self::Error> {
        Ok(Self {
            id: version
                .id
                .parse()
                .map_err(|_| MobileHistoryError::QueueWriteFailed)?,
            version: version.version,
        })
    }
}

impl MobileHistorySubscription {
    /// Новый источник должен присутствовать в точной теме, а сохранённый ответ можно править после восстановления.
    fn check_draft_reply_source(
        &self,
        target: &CurrentPlainSendTarget,
        previous: Option<DraftVersion>,
        source: uuid::Uuid,
    ) -> Result<(), MobileHistoryError> {
        let source_id = source.to_string();
        let topic = target.history_scope().topic_id.map(|id| id.to_string());
        let shown = {
            let snapshot = self.snapshots.borrow();
            snapshot.status == super::MobileHistoryStatus::Ready
                && snapshot.rows.iter().any(|row| {
                    row.id == source_id && row.reply_topic.is_some() && row.reply_topic == topic
                })
        };
        let persisted = || {
            self.services
                .sync
                .read_current_text_draft(target)
                .ok()
                .flatten()
                .is_some_and(|draft| {
                    previous.is_some_and(|version| {
                        version.id == draft.id && version.version == draft.version
                    }) && single_whole_reply(&draft).is_some_and(|reply| reply.message_id == source)
                })
        };
        if target.supports_reply() && (shown || persisted()) {
            Ok(())
        } else {
            Err(MobileHistoryError::MessageUnavailable)
        }
    }

    /// Защищает операции редактора от закрытия и смены адреса текущей подписки.
    pub(super) fn with_draft_target<T>(
        &self,
        run: impl FnOnce(&CurrentPlainSendTarget) -> Result<T, MobileHistoryError>,
    ) -> Result<T, MobileHistoryError> {
        let composer = self.composer.lock().unwrap();
        if composer.closed {
            return Err(MobileHistoryError::Closed);
        }
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        run(composer
            .target
            .as_ref()
            .ok_or(MobileHistoryError::ComposerUnavailable)?)
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Читает последнее поддерживаемое поле точной темы после проверки доступа.
    pub fn read_text_draft(&self) -> Result<Option<MobileTextDraft>, MobileHistoryError> {
        let composer = self.composer.lock().unwrap();
        if composer.closed {
            return Err(MobileHistoryError::Closed);
        }
        let address = &self.address;
        if !address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let draft = if let Some(target) = &composer.target {
            self.services.sync.read_current_text_draft(target)
        } else if composer.cached_draft_denied {
            return Err(MobileHistoryError::ComposerUnavailable);
        } else {
            self.services.sync.read_cached_text_draft(
                &address.owner,
                address.generation,
                address.scope,
            )
        };
        draft
            .map(|draft| {
                draft.map(|draft| MobileTextDraft {
                    markdown: single_whole_reply(&draft)
                        .map_or_else(|| draft.markdown.clone(), |reply| reply.answer.clone()),
                    reply_source: single_whole_reply(&draft)
                        .map(|reply| reply.message_id.to_string()),
                    version: DraftVersion {
                        id: draft.id,
                        version: draft.version,
                    }
                    .into(),
                })
            })
            .map_err(|_| MobileHistoryError::QueueWriteFailed)
    }

    /// Сохраняет правку локально для входа исходного экрана.
    pub fn save_text_draft(
        &self,
        markdown: String,
        previous: Option<MobileTextDraftVersion>,
    ) -> Result<MobileTextDraftVersion, MobileHistoryError> {
        self.save_composer_draft(markdown, previous, None)
    }

    /// Сохраняет ввод с оригиналом, который принадлежит точной теме редактора.
    pub fn save_composer_draft(
        &self,
        markdown: String,
        previous: Option<MobileTextDraftVersion>,
        reply_source: Option<String>,
    ) -> Result<MobileTextDraftVersion, MobileHistoryError> {
        let previous = previous.map(TryInto::try_into).transpose()?;
        let source = reply_source
            .map(|id| {
                id.parse()
                    .map_err(|_| MobileHistoryError::MessageUnavailable)
            })
            .transpose()?;
        self.with_draft_target(|target| {
            if let Some(source) = source {
                self.check_draft_reply_source(target, previous, source)?;
            }
            self.services
                .sync
                .save_current_composer_draft(target, previous, markdown, source)
                .map(Into::into)
                .map_err(|_| MobileHistoryError::QueueWriteFailed)
        })
    }

    /// Передаёт очереди замороженный снимок вместе с версией для очистки.
    pub async fn send_text_draft(
        &self,
        markdown: String,
        draft: Option<MobileTextDraftVersion>,
    ) -> Result<String, MobileHistoryError> {
        self.send_composer_draft(markdown, draft, None).await
    }

    /// Передаёт замороженный ответ на перепроверку оригинала и запись очереди.
    pub async fn send_composer_draft(
        &self,
        markdown: String,
        draft: Option<MobileTextDraftVersion>,
        reply_source: Option<String>,
    ) -> Result<String, MobileHistoryError> {
        if markdown.trim().is_empty() {
            return Err(MobileHistoryError::InvalidMessage);
        }
        let source = reply_source
            .map(|id| {
                id.parse()
                    .map_err(|_| MobileHistoryError::MessageUnavailable)
            })
            .transpose()?;
        self.request_send(markdown, Vec::new(), draft, source).await
    }
}
