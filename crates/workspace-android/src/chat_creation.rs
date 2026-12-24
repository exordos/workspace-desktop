//! Передаёт Android список собеседников и открытие лички через общий модуль создания разговоров.

use workspace_core::{
    context::SessionGeneration,
    messenger::{creation::ConversationCreationError, search},
    runtime::SourceError,
};

use crate::{
    profile::WorkspaceProfile,
    sections::{SectionReadError, SectionWriteError, parse_resource},
    session::OwnerContext,
};

/// Краткая карточка доступного собеседника.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct DirectChatPeer {
    pub id: String,            // UUID участника текущего проекта.
    pub name: String,          // Имя из общего справочника.
    pub email: Option<String>, // Доступный участникам адрес справочника.
}

/// Проверяет строку локального каталога по общим правилам поиска.
#[uniffi::export]
pub fn chat_catalog_matches(query: String, text: String) -> bool {
    search::matches(&search::normalize_query(&query), &text)
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Читает возможных собеседников текущего входа через общий справочник.
    pub async fn load_direct_chat_peers(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<DirectChatPeer>, SectionReadError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let rows = services
            .source
            .direct_chat_peers(&services.sync, &owner, generation)
            .await?;
        self.services()?;
        services
            .auth
            .with_confirmed_generation(&owner, generation, || {
                rows.into_iter()
                    .map(|(id, user)| DirectChatPeer {
                        id: id.to_string(),
                        name: user.display_name,
                        email: user.email,
                    })
                    .collect()
            })
            .map_err(Into::into)
    }

    /// Сначала ищет личку, затем при необходимости создаёт её для той же пары пользователей.
    pub async fn open_or_create_direct_chat(
        &self,
        owner: OwnerContext,
        generation: u64,
        peer_id: String,
    ) -> Result<String, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let peer = parse_resource(&peer_id)?;
        let stream = services
            .source
            .open_or_create_direct(&services.sync, &owner, generation, peer)
            .await?;
        self.services()?;
        services
            .auth
            .with_confirmed_generation(&owner, generation, || {
                services.catalog.refresh(owner.clone(), generation);
                stream.to_string()
            })
            .map_err(Into::into)
    }
}

impl From<ConversationCreationError> for SectionWriteError {
    /// Передаёт стабильные категории отказа и неизвестного исхода без сетевого ответа.
    fn from(error: ConversationCreationError) -> Self {
        match error {
            ConversationCreationError::Auth(error) => error.into(),
            ConversationCreationError::InvalidInput => Self::InvalidInput,
            ConversationCreationError::Archived | ConversationCreationError::Rejected(409) => {
                Self::Conflict
            }
            ConversationCreationError::Rejected(401 | 403)
            | ConversationCreationError::Source(
                SourceError::Unauthorized | SourceError::Forbidden,
            ) => Self::Denied,
            ConversationCreationError::Rejected(404) => Self::NotFound,
            ConversationCreationError::Rejected(400 | 422) => Self::InvalidInput,
            ConversationCreationError::Unknown => Self::UnknownOutcome,
            _ => Self::Unavailable,
        }
    }
}
