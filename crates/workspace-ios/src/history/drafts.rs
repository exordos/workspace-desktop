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
                    }) && draft.replies.as_ref().is_some_and(|replies| {
                        replies.tabs.iter().any(|reply| reply.message_id == source)
                    })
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

/// Вкладка обычной цитаты, сохранённая вместе с текстом.
#[derive(uniffi::Record, Clone)]
pub struct MobileQuoteTab {
    pub id: String,               // Постоянный UUID вкладки.
    pub message_id: String,       // UUID оригинала.
    pub fragment: Option<String>, // Выделение из оригинала.
    pub answer: String,           // Ввод вкладки.
    pub creation: u64,            // Порядок создания вкладки.
}

/// Полный снимок вкладок редактора.
#[derive(uniffi::Record, Clone)]
pub struct MobileQuoteDraft {
    pub active: String,            // UUID активной вкладки.
    pub tabs: Vec<MobileQuoteTab>, // Вкладки в порядке отправки.
}

impl TryFrom<MobileQuoteDraft> for workspace_core::storage::DraftReplies {
    type Error = MobileHistoryError;
    /// Проверяет UUID до передачи снимка в Core.
    fn try_from(value: MobileQuoteDraft) -> Result<Self, Self::Error> {
        let parse = |id: String| {
            id.parse()
                .map_err(|_| MobileHistoryError::MessageUnavailable)
        };
        Ok(Self {
            active: parse(value.active)?,
            tabs: value
                .tabs
                .into_iter()
                .map(|tab| {
                    Ok(workspace_core::storage::DraftReply {
                        id: parse(tab.id)?,
                        message_id: parse(tab.message_id)?,
                        fragment: tab.fragment,
                        answer: tab.answer,
                        creation: tab.creation,
                    })
                })
                .collect::<Result<_, MobileHistoryError>>()?,
        })
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Восстанавливает вкладки обычного мобильного черновика.
    pub fn read_quote_draft(
        &self,
        expected: Option<MobileTextDraftVersion>,
    ) -> Result<Option<MobileQuoteDraft>, MobileHistoryError> {
        let expected = expected.map(TryInto::try_into).transpose()?;
        self.with_draft_target(|target| {
            let draft = self
                .services
                .sync
                .read_current_text_draft(target)
                .map_err(|_| MobileHistoryError::QueueWriteFailed)?;
            if draft.as_ref().map(|draft| (draft.id, draft.version))
                != expected.map(|version: workspace_core::storage::DraftVersion| {
                    (version.id, version.version)
                })
            {
                return Err(MobileHistoryError::QueueWriteFailed);
            }
            Ok(draft
                .and_then(|draft| draft.replies)
                .map(|replies| MobileQuoteDraft {
                    active: replies.active.to_string(),
                    tabs: replies
                        .tabs
                        .into_iter()
                        .map(|tab| MobileQuoteTab {
                            id: tab.id.to_string(),
                            message_id: tab.message_id.to_string(),
                            fragment: tab.fragment,
                            answer: tab.answer,
                            creation: tab.creation,
                        })
                        .collect(),
                }))
        })
    }

    /// Сохраняет вкладки после проверки оригиналов в текущей теме.
    pub fn save_quote_draft(
        &self,
        draft: MobileQuoteDraft,
        previous: Option<MobileTextDraftVersion>,
    ) -> Result<MobileTextDraftVersion, MobileHistoryError> {
        let previous = previous.map(TryInto::try_into).transpose()?;
        let replies: workspace_core::storage::DraftReplies = draft.try_into()?;
        self.with_draft_target(|target| {
            for tab in &replies.tabs {
                self.check_draft_reply_source(target, previous, tab.message_id)?;
            }
            self.services
                .sync
                .save_current_reply_draft(target, previous, String::new(), Some(replies))
                .map(Into::into)
                .map_err(|_| MobileHistoryError::QueueWriteFailed)
        })
    }

    /// Проверяет все оригиналы и передаёт их снимок очереди.
    pub async fn send_quote_draft(
        &self,
        draft: MobileQuoteDraft,
        version: Option<MobileTextDraftVersion>,
    ) -> Result<String, MobileHistoryError> {
        let replies: workspace_core::storage::DraftReplies = draft.try_into()?;
        let version = version.map(TryInto::try_into).transpose()?;
        let target = self
            .services
            .source
            .resolve_current_plain_send(
                &self.services.sync,
                &self.address.owner,
                self.address.generation,
                self.address.scope,
            )
            .await
            .map_err(|_| MobileHistoryError::ComposerUnavailable)?;
        let mut sources = Vec::new();
        let mut authors = Vec::new();
        for tab in &replies.tabs {
            let source = if let Some(fragment) = &tab.fragment {
                self.services
                    .source
                    .verify_fragment_reply(
                        &self.services.sync,
                        &self.address.owner,
                        self.address.generation,
                        target.history_scope(),
                        tab.message_id,
                        fragment.clone(),
                    )
                    .await
            } else {
                self.services
                    .source
                    .verify_plain_reply(
                        &self.services.sync,
                        &self.address.owner,
                        self.address.generation,
                        target.history_scope(),
                        tab.message_id,
                    )
                    .await
            }
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
            let name = if let Some(id) = source.author_id() {
                self.services
                    .source
                    .reference_user_profile(
                        &self.services.sync,
                        &self.address.owner,
                        self.address.generation,
                        id,
                    )
                    .await
                    .ok()
                    .flatten()
                    .map(|profile| profile.display_name)
                    .filter(|name| !name.trim().is_empty())
            } else {
                None
            };
            authors.push(name.unwrap_or_else(|| {
                if source.is_own_message() {
                    "You"
                } else {
                    "Participant"
                }
                .to_owned()
            }));
            sources.push(source);
        }
        let composer = self.composer.lock().unwrap();
        if composer.closed
            || !self.address.visible(&self.auth)
            || !composer
                .target
                .as_ref()
                .is_some_and(|frozen| target.same_destination(frozen))
        {
            return Err(MobileHistoryError::DraftDestinationChanged);
        }
        // Текст вкладок входит в ответ в том же порядке, что и цитаты.
        let answer = replies
            .tabs
            .iter()
            .map(|tab| tab.answer.as_str())
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        self.services
            .sync
            .prepare_current_quoted_reply(
                &target,
                answer,
                &sources,
                &authors,
                version.map(|version| (version, &replies)),
            )
            .map(|saved| saved.public_id.to_string())
            .map_err(|error| match error {
                workspace_core::sync::PrepareSendError::OpenQuoteCodeFence => {
                    MobileHistoryError::OpenQuoteCodeFence
                }
                workspace_core::sync::PrepareSendError::InvalidText => {
                    MobileHistoryError::InvalidMessage
                }
                _ => MobileHistoryError::QueueWriteFailed,
            })
    }
}
