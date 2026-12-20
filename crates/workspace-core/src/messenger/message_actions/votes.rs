//! Проверяет размещение опроса, отправляет выбор и передаёт серверное состояние истории.

use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    messenger::{MessengerSource, history::OpenHistoryError},
    runtime::SourceError,
    sync::{Sync, SyncError},
};

use super::MessageTarget;

/// Желаемое состояние варианта в одном вопросе.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PollVote {
    pub question_id: Uuid, // UUID вопроса из серверного тела.
    pub option_id: Uuid,   // UUID варианта из этого вопроса.
    pub selected: bool,    // `true` выбирает вариант, `false` снимает выбор.
}

/// Причина, по которой не удалось подтвердить выбор для текущего участника.
#[derive(Debug, Error)]
pub enum VoteError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход завершился или сменился во время команды.
    #[error("invalid or unavailable poll placement")]
    InvalidTarget, // Адрес или выбор не соответствуют известному опросу.
    #[error(transparent)]
    Access(#[from] OpenHistoryError), // Не удалось подтвердить доступную нативную тему.
    #[error("the server rejected a poll vote with HTTP {0}")]
    Rejected(u16), // Сервер явно отклонил действие, в том числе по политике опроса.
    #[error(transparent)]
    Source(#[from] SourceError), // Сбой транспорта или несогласованный ответ.
    #[error(transparent)]
    Sync(#[from] SyncError), // Не удалось прочитать или обновить локальную историю.
}

impl MessengerSource {
    /// Устанавливает выбор по исходному адресу и публикует подтверждение в локальной истории.
    pub async fn vote_in_poll(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        vote: PollVote,
    ) -> Result<(), VoteError> {
        if !target.is_valid()
            || target.scope.topic_id != Some(target.topic_id)
            || vote.question_id.is_nil()
            || vote.option_id.is_nil()
        {
            return Err(VoteError::InvalidTarget);
        }
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let access = self
            .rest
            .check_poll_vote_target(owner, &token, target)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        if !access? {
            return Err(VoteError::InvalidTarget);
        }
        let fence = sync
            .prepare_poll_vote(owner, generation, target, vote)?
            .ok_or(VoteError::InvalidTarget)?;
        let receipt = self
            .rest
            .vote_in_poll(auth, owner, generation, &token, target, vote)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        if !sync.confirm_poll_vote(owner, generation, target, &fence, &receipt?)? {
            return Err(VoteError::InvalidTarget);
        }
        Ok(())
    }
}
