//! Подключает Android-карточки и команды подтверждённой темы к общему Workspace Calls.

mod session;

pub use session::{AndroidWorkspaceCallMedia, WorkspaceCallSession};

use super::{ChatConversation, CurrentPlainSendTarget};
use crate::{
    profile::ProfileServices,
    sections::{SectionReadError, parse_resource},
};
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;
use workspace_core::{
    context::{OwnerContext, SessionGeneration},
    messenger::calls::{WorkspaceCallError as CoreCallError, WorkspaceMeet},
    runtime::SourceError,
    storage::HistoryScope,
};

/// Встреча, подтверждённая для точной темы текущего входа.
#[derive(uniffi::Record)]
pub struct WorkspaceCallEntry {
    pub id: String,         // UUID встречи.
    pub topic_id: String,   // UUID физической темы.
    pub created_at: String, // Серверное время создания.
    pub updated_at: String, // Серверное время последнего изменения.
}

/// Подтверждённое состояние карточки из истории.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum WorkspaceCallStatus {
    Active, // Встреча остаётся доступной.
    Ended,  // Сервер подтвердил завершение.
}

/// Ошибка операции без адреса комнаты, секрета или данных ответа.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum WorkspaceCallError {
    #[error("the workspace session or call route ended")]
    StaleSession, // Профиль, экран или поколение уже недоступны.
    #[error("invalid workspace call reference")]
    InvalidInput, // UUID встречи не пригоден для запроса.
    #[error("workspace denied the call operation")]
    Denied, // Право на выбранную тему или действие не подтверждено.
    #[error("the workspace call ended")]
    Ended, // Встреча закрыта сервером.
    #[error("another workspace call is still open")]
    Busy, // Нужно дождаться выхода из прежней комнаты.
    #[error("the workspace call command could not be confirmed")]
    Unavailable, // Сеть или состояние сервера требуют сверки.
    #[error("the Android call media could not be started or stopped")]
    Media, // Системный медиаклиент не выполнил действие.
}

/// Допуск к команде точной темы и профиль, которому принадлежит вход.
struct CallContext {
    profile: Arc<ProfileServices>, // Службы исходного аккаунта и защитный бюджет входа.
    owner: OwnerContext,           // Полный контекст сервера, проекта и пользователя.
    generation: SessionGeneration, // Поколение, которым открыта история.
    scope: HistoryScope,           // Подтверждённая нативная тема разговора.
    route: watch::Receiver<bool>,  // Закрытие исходной истории до завершения подключения.
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Читает встречи только из подтверждённой темы текущего разговора.
    pub async fn list_workspace_calls(
        &self,
    ) -> Result<Vec<WorkspaceCallEntry>, WorkspaceCallError> {
        let context = self.call_context().await?;
        let rows = context
            .profile
            .source
            .list_workspace_calls(
                &context.profile.sync,
                &context.owner,
                context.generation,
                context.scope,
            )
            .await?;
        context.check_route()?;
        Ok(rows.into_iter().map(WorkspaceCallEntry::from).collect())
    }

    /// Получает одну встречу и проверяет её точную тему.
    pub async fn get_workspace_call(
        &self,
        call_id: String,
    ) -> Result<Option<WorkspaceCallEntry>, WorkspaceCallError> {
        let context = self.call_context().await?;
        let id = parse_resource(&call_id)?;
        let row = context.read(id).await?;
        context.check_route()?;
        Ok(row.map(WorkspaceCallEntry::from))
    }

    /// Сверяет доступность серверной карточки и учитывает общий кеш завершённых встреч.
    pub async fn check_workspace_call(
        &self,
        call_id: String,
    ) -> Result<WorkspaceCallStatus, WorkspaceCallError> {
        let context = self.call_context().await?;
        let id = parse_resource(&call_id)?;
        let topic = context
            .profile
            .source
            .resolve_workspace_call_topic(
                &context.profile.sync,
                &context.owner,
                context.generation,
                context.scope,
            )
            .await?;
        context.check_route()?;
        let ended = context
            .profile
            .source
            .check_workspace_meet(
                &context.profile.auth,
                &context.owner,
                context.generation,
                topic,
                id,
            )
            .await?;
        context.check_route()?;
        Ok(if ended {
            WorkspaceCallStatus::Ended
        } else {
            WorkspaceCallStatus::Active
        })
    }

    /// Сверяет исходный UUID перед созданием или повтором после неопределённого ответа.
    pub async fn create_workspace_call(
        &self,
        call_id: String,
    ) -> Result<WorkspaceCallEntry, WorkspaceCallError> {
        let context = self.call_context().await?;
        let id = parse_resource(&call_id)?;
        let existing = context.read(id).await?;
        context.check_route()?;
        let row = if let Some(existing) = existing {
            existing
        } else {
            context
                .profile
                .source
                .create_workspace_call(
                    &context.profile.sync,
                    &context.owner,
                    context.generation,
                    context.scope,
                    id,
                )
                .await?
        };
        context.check_route()?;
        Ok(row.into())
    }

    /// Подключает медиаклиент к встрече точной темы и возвращает отзываемый вход.
    pub async fn join_workspace_call(
        &self,
        call_id: String,
        media: Arc<dyn AndroidWorkspaceCallMedia>,
    ) -> Result<Arc<WorkspaceCallSession>, WorkspaceCallError> {
        session::join(self.call_context().await?, parse_resource(&call_id)?, media).await
    }
}

impl ChatConversation {
    /// Получает зафиксированную обычную нативную тему до обращения к Calls API.
    async fn call_context(&self) -> Result<CallContext, WorkspaceCallError> {
        let profile = self.services()?;
        let scope = self
            .state
            .lock()
            .await
            .send_target
            .as_ref()
            .filter(|target| target.supports_reply())
            .map(CurrentPlainSendTarget::history_scope)
            .ok_or(WorkspaceCallError::Denied)?;
        let context = CallContext {
            profile,
            owner: self.owner.clone(),
            generation: self.generation,
            scope,
            route: self.closed.subscribe(),
        };
        context.check_route()?;
        Ok(context)
    }
}

impl CallContext {
    /// Повторяет проверку маршрута и поколения перед применением результата.
    fn check_route(&self) -> Result<(), WorkspaceCallError> {
        if *self.route.borrow() || *self.profile.media_closed.borrow() {
            return Err(WorkspaceCallError::StaleSession);
        }
        self.profile
            .auth
            .with_confirmed_generation(&self.owner, self.generation, || ())
            .map_err(|error| WorkspaceCallError::from(CoreCallError::from(error)))
    }

    /// Читает карточку только той темы, которой принадлежит эта операция.
    async fn read(&self, id: Uuid) -> Result<Option<WorkspaceMeet>, WorkspaceCallError> {
        Ok(self
            .profile
            .source
            .get_workspace_call(
                &self.profile.sync,
                &self.owner,
                self.generation,
                self.scope,
                id,
            )
            .await?)
    }
}

impl From<WorkspaceMeet> for WorkspaceCallEntry {
    /// Переносит в карточку только публичные реквизиты встречи.
    fn from(row: WorkspaceMeet) -> Self {
        Self {
            id: row.uuid.to_string(),
            topic_id: row.topic_uuid.to_string(),
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<CoreCallError> for WorkspaceCallError {
    /// Сохраняет разделение между закрытой встречей, отзывом и временной ошибкой.
    fn from(error: CoreCallError) -> Self {
        match error {
            CoreCallError::Auth(error) => SectionReadError::from(error).into(),
            CoreCallError::Source(SourceError::Forbidden | SourceError::Unauthorized)
            | CoreCallError::Rejected => Self::Denied,
            CoreCallError::InvalidReference => Self::InvalidInput,
            CoreCallError::Ended => Self::Ended,
            CoreCallError::Source(_) => Self::Unavailable,
        }
    }
}

impl From<SectionReadError> for WorkspaceCallError {
    /// Передаёт отказ проверки профиля или адреса в отдельную модель звонка.
    fn from(error: SectionReadError) -> Self {
        match error {
            SectionReadError::StaleSession => Self::StaleSession,
            SectionReadError::Denied | SectionReadError::NotFound => Self::Denied,
            SectionReadError::InvalidInput => Self::InvalidInput,
            SectionReadError::Unavailable => Self::Unavailable,
        }
    }
}
