//! Проверяет входящие Android-ссылки на темы через общий парсер и авторизацию Core.

use workspace_core::{
    context::SessionGeneration, messenger::references::parse_workspace_conversation_link,
    storage::HistoryScope,
};

use crate::{profile::WorkspaceProfile, sections::SectionReadError, session::OwnerContext};

/// Точная тема, которую можно открыть через штатное действие истории.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct WorkspaceTopicLink {
    pub stream_id: String, // UUID канала выбранного проекта.
    pub topic_id: String,  // UUID проверенной темы канала.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Принимает ссылку `ew://` на конкретную тему доступного входа и проверяет её на сервере.
    pub async fn resolve_workspace_topic_link(
        &self,
        owner: OwnerContext,
        generation: u64,
        url: String,
    ) -> Result<Option<WorkspaceTopicLink>, SectionReadError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let candidate = services
            .auth
            .with_confirmed_generation(&owner, generation, || {
                let (scheme, _) = url.split_once(':')?;
                if !scheme.eq_ignore_ascii_case("ew") {
                    return None;
                }
                let (stream_id, topic_id) = parse_workspace_conversation_link(&url, &owner)?;
                Some((stream_id, topic_id?))
            })?;
        let Some((stream_id, topic_id)) = candidate else {
            return Ok(None);
        };
        let scope = HistoryScope {
            stream_id,
            topic_id: Some(topic_id),
        };
        let access = services
            .source
            .verify_conversation_access(&services.sync, &owner, generation, scope)
            .await;
        self.services()?;
        match access.map_err(SectionReadError::from) {
            Ok(_) => Ok(Some(WorkspaceTopicLink {
                stream_id: stream_id.to_string(),
                topic_id: topic_id.to_string(),
            })),
            Err(SectionReadError::Denied | SectionReadError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }
}
