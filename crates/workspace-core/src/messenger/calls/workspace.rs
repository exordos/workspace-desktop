//! Управляет встречами Workspace из темы и проверяет границы текущего входа.
//! Здесь команды создания, входа и выхода и данные доступа к комнате.

use std::{
    collections::{HashSet, VecDeque},
    sync::Mutex,
};

use reqwest::Url;
use serde::Deserialize;
use thiserror::Error;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    auth::{Auth, AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    runtime::SourceError,
    storage::HistoryScope,
    sync::Sync,
};

use super::super::MessengerSource;

/// Хранит завершённые встречи в пределах входа пользователя.
#[derive(Default)]
pub(in crate::messenger) struct EndedCalls {
    entries: Mutex<EndedCallEntries>, // Завершения в порядке добавления.
}

/// Содержит быстрый поиск и порядок удаления старых завершений.
#[derive(Default)]
struct EndedCallEntries {
    keys: HashSet<(OwnerContext, SessionGeneration, Uuid, Uuid)>, // Владелец, вход, тема и встреча.
    order: VecDeque<(OwnerContext, SessionGeneration, Uuid, Uuid)>, // Порядок добавления ключей.
}

impl EndedCalls {
    /// Запоминает подтверждённое завершение с ограничением размера.
    fn insert(&self, owner: &OwnerContext, generation: SessionGeneration, topic: Uuid, meet: Uuid) {
        let mut entries = self.entries.lock().unwrap();
        let key = (owner.clone(), generation, topic, meet);
        if entries.keys.contains(&key) {
            return;
        }
        if entries.keys.len() >= 4096 {
            if let Some(oldest) = entries.order.pop_front() {
                entries.keys.remove(&oldest);
            }
        }
        entries.keys.insert(key.clone());
        entries.order.push_back(key);
    }

    /// Проверяет наличие завершённой встречи в этом входе.
    fn contains(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        topic: Uuid,
        meet: Uuid,
    ) -> bool {
        self.entries
            .lock()
            .unwrap()
            .keys
            .contains(&(owner.clone(), generation, topic, meet))
    }
}

/// Подтверждённая сервером встреча в конкретной теме.
#[derive(Clone, Debug, Deserialize)]
pub struct WorkspaceMeet {
    pub uuid: Uuid,         // Идентификатор встречи.
    pub topic_uuid: Uuid,   // Тема, которой принадлежит встреча.
    pub project_id: String, // Проект владельца встречи.
    pub created_at: String, // Время создания с сервера.
    pub updated_at: String, // Время последнего изменения.
}

/// Короткоживущий доступ к комнате, связанный с одним устройством и входом.
pub struct WorkspaceCallGrant {
    pub(super) url: Url,                               // Проверенный адрес RTC.
    pub(super) token: Zeroizing<String>,               // Секрет доступа к комнате.
    release: Option<tokio::sync::oneshot::Sender<()>>, // Пока канал открыт, серверный вход принадлежит допуску.
    completed: Option<tokio::sync::oneshot::Receiver<Result<(), WorkspaceCallError>>>, // Результат единственного выхода.
    owner: OwnerContext,           // Владелец входа.
    generation: SessionGeneration, // Поколение входа.
}

impl WorkspaceCallGrant {
    /// Передаёт доступ медиаадаптеру без копирования секрета.
    pub fn with_access<T>(&self, use_access: impl FnOnce(&Url, &str) -> T) -> T {
        use_access(&self.url, &self.token)
    }
}

/// Ошибка команды встречи.
#[derive(Debug, Error)]
pub enum WorkspaceCallError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход завершён или недоступен.
    #[error(transparent)]
    Source(#[from] SourceError), // Сбой HTTP или неверный ответ.
    #[error("invalid call reference")]
    InvalidReference, // Некорректный идентификатор.
    #[error("call ended")]
    Ended, // Сервер сообщил об отсутствии встречи.
    #[error("call transition rejected")]
    Rejected, // Сервер отклонил переход.
}

/// Держит серверный вход до освобождения канала, даже если ожидание отменено.
pub(in crate::messenger) fn start_workspace_join(
    rest: std::sync::Arc<crate::messenger::rest::RestClient>,
    request_owner: OwnerContext,
    token: Zeroizing<String>,
    meet: Uuid,
    device: Uuid,
) -> (
    tokio::sync::oneshot::Receiver<Result<(Url, Zeroizing<String>, String), WorkspaceCallError>>,
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<Result<(), WorkspaceCallError>>,
) {
    let (result_tx, result_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let result = rest
            .join_workspace_meet(&request_owner, &token, meet, device)
            .await;
        let etag = result.as_ref().ok().map(|(_, _, etag)| etag.clone());
        let delivered = result_tx.send(result).is_ok();
        // Закрытие канала означает отмену или освобождение допуска.
        if delivered {
            let _ = release_rx.await;
        }
        if let Some(etag) = etag {
            let result = rest
                .leave_workspace_meet(&request_owner, &token, meet, device, &etag)
                .await;
            let _ = done_tx.send(result);
        }
    });
    (result_rx, release_tx, done_rx)
}

impl MessengerSource {
    /// Разрешает тему звонка в доступном стриме, включая тему лички по умолчанию.
    pub async fn resolve_workspace_call_topic(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
    ) -> Result<Uuid, WorkspaceCallError> {
        if scope.stream_id.is_nil() || scope.topic_id.is_some_and(|id| id.is_nil()) {
            return Err(WorkspaceCallError::InvalidReference);
        }
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self
            .rest
            .resolve_workspace_call_topic(owner, &token, scope)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        result
    }

    /// Создаёт встречу в проверенной теме. Карточкой владеет Calls API.
    pub async fn create_workspace_call(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        meet: Uuid,
    ) -> Result<WorkspaceMeet, WorkspaceCallError> {
        let topic = self
            .resolve_workspace_call_topic(sync, owner, generation, scope)
            .await?;
        self.create_workspace_meet(sync.auth(), owner, generation, topic, meet)
            .await
    }

    /// Загружает встречу только для проверенной темы и проекта.
    pub async fn get_workspace_call(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        meet: Uuid,
    ) -> Result<Option<WorkspaceMeet>, WorkspaceCallError> {
        let topic = self
            .resolve_workspace_call_topic(sync, owner, generation, scope)
            .await?;
        Ok(self
            .get_workspace_meet(sync.auth(), owner, generation, meet)
            .await?
            .filter(|row| row.topic_uuid == topic))
    }

    /// Входит во встречу после сверки её темы с открытым разговором.
    pub async fn join_workspace_call(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
        meet: Uuid,
        device: Uuid,
    ) -> Result<WorkspaceCallGrant, WorkspaceCallError> {
        let topic = self
            .resolve_workspace_call_topic(sync, owner, generation, scope)
            .await?;
        self.join_workspace_topic_meet(sync.auth(), owner, generation, topic, meet, device)
            .await
    }

    /// Читает встречи проверенной темы для защищённого разговора без карточки.
    pub async fn list_workspace_calls(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
    ) -> Result<Vec<WorkspaceMeet>, WorkspaceCallError> {
        let topic = self
            .resolve_workspace_call_topic(sync, owner, generation, scope)
            .await?;
        self.workspace_topic_meets(sync.auth(), owner, generation, topic)
            .await
    }

    /// Загружает встречи выбранной темы.
    pub async fn workspace_topic_meets(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        topic: Uuid,
    ) -> Result<Vec<WorkspaceMeet>, WorkspaceCallError> {
        if topic.is_nil() {
            return Err(WorkspaceCallError::InvalidReference);
        }
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self.rest.workspace_topic_meets(owner, &token, topic).await;
        auth.with_active_generation(owner, generation, || ())?;
        Ok(result?)
    }

    /// Проверяет сохранённое завершение в текущей сессии.
    fn workspace_meet_ended(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        topic: Uuid,
        meet: Uuid,
    ) -> Result<bool, WorkspaceCallError> {
        if topic.is_nil() || meet.is_nil() {
            return Err(WorkspaceCallError::InvalidReference);
        }
        Ok(auth.with_active_generation(owner, generation, || {
            self.ended_calls.contains(owner, generation, topic, meet)
        })?)
    }

    /// Проверяет встречу и запоминает ответ об её завершении.
    pub async fn check_workspace_meet(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        topic: Uuid,
        meet: Uuid,
    ) -> Result<bool, WorkspaceCallError> {
        if self.workspace_meet_ended(auth, owner, generation, topic, meet)? {
            return Ok(true);
        }
        let result = self
            .get_workspace_meet(auth, owner, generation, meet)
            .await?;
        match result {
            Some(card) if card.topic_uuid != topic => Err(SourceError::InvalidResponse.into()),
            Some(_) => self.workspace_meet_ended(auth, owner, generation, topic, meet),
            None => {
                auth.with_active_generation(owner, generation, || {
                    self.ended_calls.insert(owner, generation, topic, meet)
                })?;
                Ok(true)
            }
        }
    }

    /// Входит в проверенную встречу и запоминает завершение при отказе сервера с 404.
    async fn join_workspace_topic_meet(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        topic: Uuid,
        meet: Uuid,
        device: Uuid,
    ) -> Result<WorkspaceCallGrant, WorkspaceCallError> {
        if self
            .check_workspace_meet(auth, owner, generation, topic, meet)
            .await?
        {
            return Err(WorkspaceCallError::Ended);
        }
        match self
            .join_workspace_meet(auth, owner, generation, meet, device)
            .await
        {
            Err(WorkspaceCallError::Ended) => {
                auth.with_active_generation(owner, generation, || {
                    self.ended_calls.insert(owner, generation, topic, meet)
                })?;
                Err(WorkspaceCallError::Ended)
            }
            result => result,
        }
    }

    /// Читает карточку встречи в текущем входе.
    pub async fn get_workspace_meet(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        meet: Uuid,
    ) -> Result<Option<WorkspaceMeet>, WorkspaceCallError> {
        if meet.is_nil() {
            return Err(WorkspaceCallError::InvalidReference);
        }
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self.rest.get_workspace_meet(owner, &token, meet).await;
        auth.with_active_generation(owner, generation, || ())?;
        Ok(result?)
    }

    /// Создаёт встречу с заранее выбранным UUID для сверки при неопределённом ответе.
    pub async fn create_workspace_meet(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        topic: Uuid,
        meet: Uuid,
    ) -> Result<WorkspaceMeet, WorkspaceCallError> {
        if topic.is_nil() || meet.is_nil() {
            return Err(WorkspaceCallError::InvalidReference);
        }
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self
            .rest
            .create_workspace_meet(owner, &token, topic, meet)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        Ok(result?)
    }

    /// Входит в комнату с идентификатором текущего устройства.
    pub async fn join_workspace_meet(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        meet: Uuid,
        device: Uuid,
    ) -> Result<WorkspaceCallGrant, WorkspaceCallError> {
        if meet.is_nil() || device.is_nil() {
            return Err(WorkspaceCallError::InvalidReference);
        }
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        // Отдельная задача завершит серверный вход, даже если вызывающая сторона отменит ожидание.
        let rest = self.rest.clone();
        let request_owner = owner.clone();
        let token = Zeroizing::new(token.to_string());
        let (result_rx, release_tx, done_rx) =
            start_workspace_join(rest, request_owner, token, meet, device);
        let result = result_rx.await.map_err(|_| WorkspaceCallError::Rejected)?;
        auth.with_active_generation(owner, generation, || ())?;
        let (url, token, _) = result?;
        Ok(WorkspaceCallGrant {
            url,
            token,
            release: Some(release_tx),
            completed: Some(done_rx),
            owner: owner.clone(),
            generation,
        })
    }

    /// Завершает только тот вход, для которого сервер выдал версию.
    pub async fn leave_workspace_meet(
        &self,
        auth: &Auth,
        mut grant: WorkspaceCallGrant,
    ) -> Result<(), WorkspaceCallError> {
        // Задача выхода продолжит работу и при отмене ожидания вызывающей стороной.
        drop(grant.release.take());
        let completed = grant.completed.take().ok_or(WorkspaceCallError::Rejected)?;
        let result = completed.await.map_err(|_| WorkspaceCallError::Rejected)?;
        auth.with_active_generation(&grant.owner, grant.generation, || ())?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Завершение доступно только владельцу исходного входа и темы.
    #[test]
    fn ended_calls_are_scoped_to_session_and_topic() {
        let owner = OwnerContext {
            account_id: crate::context::AccountId("account".into()),
            server: "https://example.com".into(),
            organization_id: "org".into(),
            project_id: "project".into(),
            user_id: "user".into(),
        };
        let topic = Uuid::new_v4();
        let meet = Uuid::new_v4();
        let cache = EndedCalls::default();
        cache.insert(&owner, SessionGeneration(1), topic, meet);
        assert!(cache.contains(&owner, SessionGeneration(1), topic, meet));
        assert!(!cache.contains(&owner, SessionGeneration(2), topic, meet));
        assert!(!cache.contains(&owner, SessionGeneration(1), Uuid::new_v4(), meet));
        let mut other = owner.clone();
        other.project_id = "other".into();
        assert!(!cache.contains(&other, SessionGeneration(1), topic, meet));
    }
    /// При заполнении удаляется только самое старое завершение.
    #[test]
    fn ended_calls_evict_oldest_entry() {
        let owner = OwnerContext {
            account_id: crate::context::AccountId("account".into()),
            server: "https://example.com".into(),
            organization_id: "org".into(),
            project_id: "project".into(),
            user_id: "user".into(),
        };
        let topic = Uuid::from_u128(1);
        let generation = SessionGeneration(1);
        let cache = EndedCalls::default();
        for id in 1..=4097 {
            cache.insert(&owner, generation, topic, Uuid::from_u128(id));
        }
        assert!(!cache.contains(&owner, generation, topic, Uuid::from_u128(1)));
        assert!(cache.contains(&owner, generation, topic, Uuid::from_u128(2)));
        assert!(cache.contains(&owner, generation, topic, Uuid::from_u128(4097)));
    }
}
