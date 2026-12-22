//! Передаёт мобильному экрану страницы упоминаний одного подтверждённого входа.

use crate::{MobileAuth, OwnerContext, mobile_auth::on_worker};
use uuid::Uuid;
use workspace_core::{
    context::SessionGeneration,
    messenger::{
        activity::{ActivityMessageError, ActivityMessageFilter, ActivityMessagePreview},
        catalog::PreviewPart,
    },
};

/// Одно серверное упоминание с точным адресом исходного сообщения.
#[derive(uniffi::Record)]
pub struct MobileMention {
    pub id: String,              // UUID сообщения.
    pub stream_id: String,       // UUID разговора.
    pub topic_id: String,        // UUID темы.
    pub author: Option<String>,  // Подтверждённое имя автора, если оно доступно.
    pub preview: Option<String>, // Безопасный текст краткого превью.
    pub read: bool,              // Признак прочитанного сообщения.
}

/// Страница и маркер следующей страницы того же фильтра.
#[derive(uniffi::Record)]
pub struct MobileMentionPage {
    pub rows: Vec<MobileMention>, // Сообщения от новых к старым.
    pub next: Option<String>,     // Маркер продолжения, None означает конец.
}

/// Ошибка чтения списка упоминаний.
#[derive(Debug, uniffi::Error)]
pub enum MobileMentionError {
    StaleSession,  // Вход или профиль уже закрыт.
    Unavailable,   // Список сейчас недоступен, можно повторить.
    AccessLost,    // Сервер отказал в доступе.
    ExpiredMarker, // Страница устарела, нужно начать заново.
}
impl std::fmt::Display for MobileMentionError {
    /// Возвращает название ошибки без данных запроса.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for MobileMentionError {}
impl From<ActivityMessageError> for MobileMentionError {
    /// Сохраняет причины, важные для повтора и безопасности экрана.
    fn from(error: ActivityMessageError) -> Self {
        match error {
            ActivityMessageError::InactiveSession => Self::StaleSession,
            ActivityMessageError::Unavailable => Self::Unavailable,
            ActivityMessageError::AccessLost => Self::AccessLost,
            ActivityMessageError::ExpiredMarker => Self::ExpiredMarker,
        }
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Читает страницу упоминаний строго в указанном владельце и поколении.
    pub async fn load_mobile_mentions(
        &self,
        owner: OwnerContext,
        generation: u64,
        unread: bool,
        marked: bool,
        marker: Option<String>,
    ) -> Result<MobileMentionPage, MobileMentionError> {
        let marker = marker
            .map(|value| Uuid::parse_str(&value).map_err(|_| MobileMentionError::ExpiredMarker))
            .transpose()?;
        let owner: workspace_core::context::OwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let (_, services) = self
            .direct_chat_services()
            .ok_or(MobileMentionError::StaleSession)?;
        let request_owner = owner.clone();
        let result = on_worker(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| MobileMentionError::Unavailable)?;
            runtime.block_on(async move {
                let filter = if marked {
                    ActivityMessageFilter::Marked
                } else if unread {
                    ActivityMessageFilter::UnreadMentions
                } else {
                    ActivityMessageFilter::Mentions
                };
                let page = services
                    .source
                    .activity_messages(&services.sync, &request_owner, generation, filter, marker)
                    .await?;
                Ok(MobileMentionPage {
                    rows: page
                        .messages
                        .into_iter()
                        .map(|message| MobileMention {
                            id: message.id.to_string(),
                            stream_id: message.stream_id.to_string(),
                            topic_id: message.topic_id.to_string(),
                            author: message.author_name,
                            preview: match message.preview {
                                ActivityMessagePreview::Text(text) => {
                                    let text: String =
                                        text.parts()
                                            .iter()
                                            .map(|part| match part {
                                                PreviewPart::Text(value)
                                                | PreviewPart::Time(value) => value.as_str(),
                                                _ => " ",
                                            })
                                            .collect();
                                    let text = text.trim().to_owned();
                                    (!text.is_empty()).then_some(text)
                                }
                                _ => None,
                            },
                            read: message.read,
                        })
                        .collect(),
                    next: page.next.map(|id| id.to_string()),
                })
            })
        })
        .await
        .unwrap_or(Err(MobileMentionError::Unavailable));
        let (auth, _) = self
            .direct_chat_services()
            .ok_or(MobileMentionError::StaleSession)?;
        auth.with_confirmed_generation(&owner, generation, || result)
            .map_err(|_| MobileMentionError::StaleSession)?
    }
}

/// Локальная карточка черновика для текущего владельца.
#[derive(uniffi::Record)]
pub struct MobileActivityDraft {
    pub id: String,        // UUID локальной записи.
    pub revision: u64,     // Версия выбранного снимка.
    pub stream_id: String, // Разговор, которому принадлежит черновик.
    pub topic_id: String,  // Точная тема.
    pub preview: String,   // Ограниченное безопасное превью из Core.
}

#[uniffi::export]
impl MobileAuth {
    /// Читает локальные карточки только подтверждённого поколения текущего владельца.
    pub fn load_mobile_activity_drafts(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<MobileActivityDraft>, MobileMentionError> {
        let owner: workspace_core::context::OwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let (auth, services) = self
            .direct_chat_services()
            .ok_or(MobileMentionError::StaleSession)?;
        let drafts = services
            .sync
            .list_local_drafts(&owner, generation)
            .map_err(|_| MobileMentionError::Unavailable)?;
        auth.with_confirmed_generation(&owner, generation, || {
            drafts
                .into_iter()
                .map(|draft| MobileActivityDraft {
                    id: draft.version.id.to_string(),
                    revision: draft.version.version,
                    stream_id: draft.scope.stream_id.to_string(),
                    topic_id: draft.scope.topic_id.to_string(),
                    preview: draft.preview,
                })
                .collect()
        })
        .map_err(|_| MobileMentionError::StaleSession)
    }
}

/// Проверенный снимок и точный маршрут локального черновика.
#[derive(uniffi::Record)]
pub struct MobileActivityDraftOpening {
    pub stream_id: String, // Разговор из сохранённого каталога.
    pub topic_id: String,  // Тема из сохранённого каталога.
    pub draft: crate::history::MobileTextDraft, // Поддерживаемый текст и точная версия.
}

#[uniffi::export]
impl MobileAuth {
    /// Повторно проверяет выбранную локальную версию перед открытием редактора.
    pub fn resolve_local_draft_for_open(
        &self,
        owner: OwnerContext,
        generation: u64,
        id: String,
        revision: u64,
    ) -> Result<Option<MobileActivityDraftOpening>, MobileMentionError> {
        let id = Uuid::parse_str(&id).map_err(|_| MobileMentionError::Unavailable)?;
        let owner: workspace_core::context::OwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let (auth, services) = self
            .direct_chat_services()
            .ok_or(MobileMentionError::StaleSession)?;
        let entries = services
            .sync
            .list_local_drafts(&owner, generation)
            .map_err(|_| MobileMentionError::Unavailable)?;
        let Some(entry) = entries
            .into_iter()
            .find(|entry| entry.version.id == id && entry.version.version == revision)
        else {
            return auth
                .with_confirmed_generation(&owner, generation, || None)
                .map_err(|_| MobileMentionError::StaleSession);
        };
        let draft = services
            .sync
            .read_local_mobile_draft(&owner, generation, entry.scope, entry.version)
            .map_err(|_| MobileMentionError::Unavailable)?;
        auth.with_confirmed_generation(&owner, generation, || {
            draft.map(|draft| {
                let reply = workspace_core::storage::single_whole_reply(&draft);
                let markdown =
                    reply.map_or_else(|| draft.markdown.clone(), |reply| reply.answer.clone());
                let reply_source = reply.map(|reply| reply.message_id.to_string());
                MobileActivityDraftOpening {
                    stream_id: entry.scope.stream_id.to_string(),
                    topic_id: entry.scope.topic_id.to_string(),
                    draft: crate::history::MobileTextDraft {
                        markdown,
                        reply_source,
                        version: entry.version.into(),
                    },
                }
            })
        })
        .map_err(|_| MobileMentionError::StaleSession)
    }
}
