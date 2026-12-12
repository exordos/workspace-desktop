//! Устанавливает личный флаг подтверждённого размещения и сверяет противоречивые ответы.

use std::{collections::HashSet, sync::Mutex};

use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{Auth, AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    messenger::MessengerSource,
    runtime::SourceError,
    storage::StarConfirmation,
    sync::{Sync, SyncError},
};

use super::MessageTarget;

/// Причина, по которой не удалось подтвердить личную отметку.
#[derive(Debug, Error)]
pub enum StarError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход завершился или сменился во время команды.
    #[error("invalid or unavailable message placement")]
    InvalidTarget, // Адрес не соответствует доступной строке истории.
    #[error("a star action is already pending for this placement")]
    Pending, // Для этого сообщения уже выполняется команда в том же входе.
    #[error("the server rejected a star action with HTTP {0}")]
    Rejected(u16), // Сервер явно отклонил действие.
    #[error(transparent)]
    Source(#[from] SourceError), // Сбой транспорта или несоответствие квитанции.
    #[error(transparent)]
    Sync(SyncError), // Ошибка чтения либо записи локальной истории.
}

impl From<SyncError> for StarError {
    /// Сохраняет отдельную ошибку, если сессия завершилась во время операции.
    fn from(error: SyncError) -> Self {
        match error {
            SyncError::Auth(error) => Self::Auth(error),
            other => Self::Sync(other),
        }
    }
}

impl MessengerSource {
    /// Ставит или снимает отметку для текущего владельца точной строки ленты.
    pub async fn set_message_star(
        &self,
        auth: &Auth,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        starred: bool,
    ) -> Result<(), StarError> {
        if !target.is_valid() {
            return Err(StarError::InvalidTarget);
        }
        let _pending = self
            .star_requests
            .begin(owner, generation, target.message_id)?;
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let before = sync
            .prepare_message_star(owner, generation, target)?
            .ok_or(StarError::InvalidTarget)?;

        let result = self
            .rest
            .set_message_star(owner, &token, target, starred)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        result?;
        match sync.confirm_message_star(owner, generation, target, starred, before)? {
            StarConfirmation::Applied => return Ok(()),
            StarConfirmation::Stale => return Err(StarError::InvalidTarget),
            StarConfirmation::Reconcile => {}
        }

        // Событие могло предшествовать применению команды или отразить более поздний клик.
        // Один точный запрос различает эти варианты. Если за это время пришло следующее
        // противоречащее событие, оставляем его и не запускаем ещё один запрос.
        let before = sync
            .prepare_message_star(owner, generation, target)?
            .ok_or(StarError::InvalidTarget)?;
        let confirmed = self.rest.message_star(owner, &token, target).await;
        auth.with_active_generation(owner, generation, || ())?;
        match sync.confirm_message_star(owner, generation, target, confirmed?, before)? {
            StarConfirmation::Applied | StarConfirmation::Reconcile => Ok(()),
            StarConfirmation::Stale => Err(StarError::InvalidTarget),
        }
    }
}

/// Идентификатор команды, общий для всех окон одного входа и размещения.
#[derive(Clone, Eq, Hash, PartialEq)]
struct StarRequest {
    owner: OwnerContext,           // Полный контекст аккаунта и проекта.
    generation: SessionGeneration, // Поколение конкретного входа.
    message_id: Uuid,              // Публичный UUID размещения.
}

/// Активные действия, пока ожидают квитанцию и возможную сверку.
#[derive(Default)]
pub(in crate::messenger) struct StarRequests(Mutex<HashSet<StarRequest>>); // Занятые ключи.

impl StarRequests {
    /// Регистрирует команду и отклоняет параллельный запрос для того же размещения.
    fn begin(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        message_id: Uuid,
    ) -> Result<PendingStar<'_>, StarError> {
        let request = StarRequest {
            owner: owner.clone(),
            generation,
            message_id,
        };
        let mut active = self.0.lock().map_err(|_| SourceError::Temporary)?;
        if !active.insert(request.clone()) {
            return Err(StarError::Pending);
        }
        Ok(PendingStar {
            requests: self,
            request,
        })
    }
}

/// Освобождает ключ команды при любом исходе, включая отмену.
struct PendingStar<'a> {
    requests: &'a StarRequests, // Общий набор активных команд источника.
    request: StarRequest,       // Ключ этой команды.
}

impl Drop for PendingStar<'_> {
    /// Разрешает следующему действию занять то же размещение.
    fn drop(&mut self) {
        if let Ok(mut active) = self.requests.0.lock() {
            active.remove(&self.request);
        }
    }
}
