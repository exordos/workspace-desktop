//! Проверяет входящие Android-ссылки на темы через общий парсер и авторизацию Core.

use workspace_core::{
    context::SessionGeneration, messenger::references::parse_workspace_conversation_link,
    storage::HistoryScope,
};

use crate::{
    profile::WorkspaceProfile,
    sections::{SectionReadError, parse_resource},
    session::OwnerContext,
};

/// Точная тема, которую можно открыть через штатное действие истории.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct WorkspaceTopicLink {
    pub stream_id: String, // UUID канала выбранного проекта.
    pub topic_id: String,  // UUID проверенной темы канала.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Даёт уведомлению стабильный UUID подтверждённого входа для холодного запуска.
    pub fn capture_android_notification_login(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<String, SectionReadError> {
        Ok(self
            .services()?
            .auth
            .confirmed_login_instance(&owner.into(), SessionGeneration(generation))?
            .to_string())
    }

    /// Разрешает переход только из исходного входа и заново подтверждает доступ к теме.
    pub async fn resolve_android_notification_topic(
        &self,
        owner: OwnerContext,
        generation: u64,
        login_instance_id: String,
        address: String,
    ) -> Result<Option<WorkspaceTopicLink>, SectionReadError> {
        let Ok(login_instance) = parse_resource(&login_instance_id) else {
            return Ok(None);
        };
        let current = self.services()?;
        let context = owner.clone().into();
        let session = SessionGeneration(generation);
        if current.auth.confirmed_login_instance(&context, session)? != login_instance {
            return Ok(None);
        }
        let target = self
            .resolve_workspace_topic_link(owner, generation, address)
            .await?;
        if self
            .services()?
            .auth
            .confirmed_login_instance(&context, session)?
            != login_instance
        {
            return Ok(None);
        }
        Ok(target)
    }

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
