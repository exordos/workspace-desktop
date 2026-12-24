//! Выполняет действия над подтверждённой строкой истории.
//! Проверяет сессию перед запросом и связывает серверную квитанцию с этим входом.

mod poll_voters;
mod stars;
mod votes;

pub use poll_voters::{
    NamedPollVotersPage, PollOption, PollOptionVoters, PollVoter, PollVotersError, PollVotersPage,
    PollVotersQuery, poll_option_voters,
};
pub use stars::StarError;
pub(in crate::messenger) use stars::{StarRequests, run_star_checks};
use std::{collections::HashSet, sync::Mutex, time::Duration};
pub use votes::{PollVote, VoteError};

use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{Auth, AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    runtime::SourceError,
    storage::{HistoryMessage, HistoryScope},
    sync::{MAX_MESSAGE_CHARACTERS, Sync, SyncError},
};

use super::{
    MessengerSource,
    encryption::fragments::{fragment_display_spans, has_protected_draft},
    history::OpenHistoryError,
    references::media_references,
    send::{DirectSendError, MarkdownOrigin, SendError},
};

/// Сообщение и его фактическое размещение в открытой области истории.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MessageTarget {
    pub scope: HistoryScope, // Стрим лички или точная тема канала.
    pub topic_id: Uuid,      // Фактическая тема сообщения, в том числе в личке.
    pub message_id: Uuid,    // Публичный UUID размещения из истории.
}

impl MessageTarget {
    /// Проверяет, что указаны все UUID и что тема входит в область истории.
    pub(super) fn is_valid(self) -> bool {
        !self.scope.stream_id.is_nil()
            && !self.topic_id.is_nil()
            && !self.message_id.is_nil()
            && self
                .scope
                .topic_id
                .is_none_or(|topic| topic == self.topic_id)
    }
}

/// Квитанция, которую можно прочитать только для того же владельца и поколения входа.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MutationTicket {
    owner: OwnerContext, // Проект и пользователь, отправившие исходную команду.
    generation: SessionGeneration, // Поколение входа на момент запроса.
    id: Uuid,            // UUID запроса, назначенный сервером.
}

impl MutationTicket {
    /// Связывает UUID из ответа сервера с исходным контекстом команды.
    pub(super) fn new(owner: &OwnerContext, generation: SessionGeneration, id: Uuid) -> Self {
        Self {
            owner: owner.clone(),
            generation,
            id,
        }
    }
}

/// Ответ сервера на один запрос изменения сообщения.
#[derive(Debug, Eq, PartialEq)]
pub enum MutationReceipt {
    Applied,                  // Сервер закончил действие синхронно.
    Accepted(MutationTicket), // Сервер поставил действие в очередь и выдал квитанцию.
}

/// Состояние команды по квитанции. Публикация событий может идти позже.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationStatus {
    Pending,  // Команда ожидает применения.
    Applied,  // Изменение зафиксировано сервером.
    Rejected, // Сервер завершил команду отказом.
}

/// Ошибка вызова удаления. Неопределённый результат требует чтения истории или события.
#[derive(Debug, Error)]
pub enum DeleteError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Сессия изменилась до действия или во время ожидания ответа.
    #[error("invalid message address")]
    InvalidTarget, // UUID или область запроса не соответствуют адресу сообщения.
    #[error("the conversation is unavailable")]
    AccessLost, // Тема или стрим скрыты для исходного аккаунта.
    #[error("the server denied access to the message")]
    Forbidden, // GET или DELETE сообщения вернул 403.
    #[error("the server no longer exposes the message at this address")]
    MessageUnavailable, // Сообщение скрыто или перемещено. Это не подтверждает удаление.
    #[error("the message belongs to another author")]
    NotAuthor, // Автор подтверждённой сервером строки отличается от текущего пользователя.
    #[error("the message is outside the supported native unencrypted conversation")]
    Unsupported, // Тип строки или разговора пока не поддерживается.
    #[error("the server rejected deletion with HTTP {0}")]
    Rejected(u16), // Сервер явно отклонил команду.
    #[error("the mutation receipt reports a rejection")]
    MutationRejected, // Сервер завершил принятую команду отказом.
    #[error("deletion was already requested")]
    AwaitingHistory, // Команда уже отправлена. Точный итог ещё может прийти из журнала.
    #[error("deletion outcome is unknown")]
    Unknown, // Сервер мог принять действие. Повтор без сверки может создать новую команду.
    #[error(transparent)]
    Source(#[from] SourceError), // Проверка цели не завершилась. DELETE ещё не выполнялся.
}

impl From<OpenHistoryError> for DeleteError {
    /// Сохраняет причину отказа при проверке стрима и темы.
    fn from(error: OpenHistoryError) -> Self {
        match error {
            OpenHistoryError::AccessLost => Self::AccessLost,
            OpenHistoryError::Source(error) => Self::Source(error),
            _ => Self::Source(SourceError::InvalidResponse),
        }
    }
}

/// Удаления, для которых нельзя отправлять повтор в этом поколении входа.
#[derive(Default)]
pub(super) struct HistoryDeletions(
    Mutex<HashSet<(OwnerContext, SessionGeneration, Uuid)>>, // Владелец, поколение и строка.
);

/// Даёт цель удаления по сохранённой строке. Сервер повторно проверяет права и формат.
pub fn history_delete_target(
    owner: &OwnerContext,
    scope: HistoryScope,
    message: &HistoryMessage,
) -> Option<MessageTarget> {
    let target = MessageTarget {
        scope,
        topic_id: message.topic_id,
        message_id: message.id,
    };
    (target.is_valid()
        && message.stream_id == scope.stream_id
        && message.metadata.author_id.is_some()
        && message.metadata.author_id == owner.user_id.parse().ok()
        && message.metadata.native_source == Some(true)
        && message.body.markdown().is_some())
    .then_some(target)
}

/// Причина, по которой не удалось перечитать серверную квитанцию.
#[derive(Debug, Error)]
pub enum MutationStatusError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход из квитанции недействителен.
    #[error("the server no longer exposes the mutation receipt")]
    Unavailable, // Квитанция скрыта или истекла. Итог команды по этому ответу неизвестен.
    #[error(transparent)]
    Source(#[from] SourceError), // Сбой запроса или ответ для другого UUID или владельца.
}

/// Причина, по которой не удалось сохранить обычную правку.
#[derive(Debug, Error)]
pub enum PlainEditError {
    #[error("the message is not editable as plain text")]
    Unavailable, // Формат, автор или размещение не допускают обычную правку.
    #[error("the editor no longer matches the original message")]
    Stale, // Исходная версия или её доступ изменились.
    #[error("the new text is not valid plain markdown")]
    InvalidText, // Пустой текст, превышен лимит или обнаружен защищённый фрагмент.
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход завершился во время проверки или запроса.
    #[error(transparent)]
    History(#[from] OpenHistoryError), // Не удалось прочитать точную исходную строку.
    #[error(transparent)]
    Target(#[from] DirectSendError), // Не подтверждены нативный чат без шифрования и точная тема.
    #[error(transparent)]
    Send(#[from] SendError), // Сервер отклонил запрос или итог требует сверки.
    #[error(transparent)]
    Sync(#[from] SyncError), // Не удалось сверить или применить подтверждение в истории.
}

/// Проверяет, что видимую строку своего нативного сообщения можно предложить для правки.
pub fn is_plain_edit_candidate(owner: &OwnerContext, message: &HistoryMessage) -> bool {
    message.metadata.native_source == Some(true)
        && message.metadata.author_id.is_some()
        && message.metadata.author_id == owner.user_id.parse().ok()
        && message.body.markdown().is_some_and(unprotected_markdown)
}

/// Разрешает редактору обычного текста открывать свои сообщения без структурных файлов.
pub fn is_text_only_edit_candidate(owner: &OwnerContext, message: &HistoryMessage) -> bool {
    is_plain_edit_candidate(owner, message)
        && message
            .body
            .markdown()
            .is_some_and(|text| media_references(text).is_empty())
}

/// Оставляет работу с маркерами и ссылками на конверты специализированному редактору.
fn unprotected_markdown(markdown: &str) -> bool {
    !has_protected_draft(markdown) && fragment_display_spans(markdown).is_empty()
}

impl MessengerSource {
    /// Сохраняет правку текстового редактора после проверки отсутствия вложений с обеих сторон.
    pub async fn edit_text_only_message(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        expected: &HistoryMessage,
        markdown: &str,
    ) -> Result<(), PlainEditError> {
        if !is_text_only_edit_candidate(owner, expected) {
            return Err(PlainEditError::Unavailable);
        }
        if !media_references(markdown).is_empty() {
            return Err(PlainEditError::InvalidText);
        }
        self.edit_plain_message(sync, owner, generation, target, expected, markdown)
            .await
    }

    /// Сверяет версию редактора, отправляет один PUT и обновляет историю в том же входе.
    pub async fn edit_plain_message(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        expected: &HistoryMessage,
        markdown: &str,
    ) -> Result<(), PlainEditError> {
        if !target.is_valid()
            || (expected.stream_id, expected.topic_id, expected.id)
                != (target.scope.stream_id, target.topic_id, target.message_id)
            || !is_plain_edit_candidate(owner, expected)
        {
            return Err(PlainEditError::Unavailable);
        }
        if markdown.trim().is_empty()
            || markdown.chars().count() > MAX_MESSAGE_CHARACTERS
            || !unprotected_markdown(markdown)
        {
            return Err(PlainEditError::InvalidText);
        }
        let version = sync
            .prepare_message_edit(owner, generation, expected)?
            .ok_or(PlainEditError::Stale)?;
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;

        // Для лички проверяем тему самого сообщения, которая может отличаться от темы отправки.
        let origin = self
            .rest
            .check_markdown_topic(
                owner,
                &token,
                target.scope.stream_id,
                target.topic_id,
                false,
            )
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        let (origin, _) = origin?;
        if origin != MarkdownOrigin::Native {
            return Err(PlainEditError::Unavailable);
        }
        // Точный GET идёт после метаданных, чтобы сверить самую свежую доступную версию.
        let source = self.rest.markdown_edit_source(owner, &token, target).await;
        auth.with_active_generation(owner, generation, || ())?;
        if !source?.same_content(expected)
            || sync.prepare_message_edit(owner, generation, expected)? != Some(version)
        {
            return Err(PlainEditError::Stale);
        }
        if expected.body.markdown() == Some(markdown) {
            return Ok(());
        }
        let result = self
            .rest
            .edit_markdown_once(owner, &token, target, markdown)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        if !sync.confirm_message_edit(owner, generation, expected, version, &result?)? {
            return Err(PlainEditError::Stale);
        }
        Ok(())
    }

    /// Проверяет исходную строку и делает один DELETE с токеном её автора.
    /// Само состояние истории обновляется из серверного журнала и чтения.
    pub async fn delete_message(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
    ) -> Result<MutationReceipt, DeleteError> {
        self.delete_message_checked(auth, owner, generation, target, || Ok(()))
            .await
    }

    /// Проверяет локальное окно непосредственно перед передачей DELETE в транспорт.
    async fn delete_message_checked(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        before_delete: impl FnOnce() -> Result<(), DeleteError> + Send,
    ) -> Result<MutationReceipt, DeleteError> {
        if !target.is_valid() {
            return Err(DeleteError::InvalidTarget);
        }
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let checked = self
            .rest
            .check_deletable_message(owner, &token, target)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        checked?;
        before_delete()?;
        let result = self
            .rest
            .delete_message_once(owner, &token, target.message_id)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        Ok(match result? {
            Some(id) => MutationReceipt::Accepted(MutationTicket::new(owner, generation, id)),
            None => MutationReceipt::Applied,
        })
    }

    /// Сообщает, ожидает ли исходная строка сверки с историей после DELETE.
    pub fn awaits_history_deletion(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> bool {
        self.history_deletions
            .0
            .lock()
            .unwrap()
            .contains(&(owner.clone(), generation, id))
    }

    /// Выполняет удаление из открытой истории и ограниченно читает выданную квитанцию.
    /// При неизвестном результате повтор в том же входе блокируется даже после закрытия чата.
    pub async fn delete_history_message(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        still_visible: impl FnOnce() -> bool + Send,
    ) -> Result<(), DeleteError> {
        let address = (owner.clone(), generation, target.message_id);
        if self.awaits_history_deletion(owner, generation, target.message_id) {
            return Err(DeleteError::AwaitingHistory);
        }
        let mut reserved = false;
        let result = self
            .delete_message_checked(auth, owner, generation, target, || {
                if !still_visible() {
                    return Err(DeleteError::AccessLost);
                }
                let mut requests = self.history_deletions.0.lock().unwrap();
                requests.retain(|(context, session, _)| context != owner || *session == generation);
                if !requests.insert(address.clone()) {
                    return Err(DeleteError::AwaitingHistory);
                }
                reserved = true;
                Ok(())
            })
            .await;
        let result = match result {
            Ok(MutationReceipt::Applied) => Ok(()),
            Ok(MutationReceipt::Accepted(ticket)) => {
                tokio::time::timeout(Duration::from_secs(8), async {
                    loop {
                        match self.mutation_status(auth, &ticket).await {
                            Ok(MutationStatus::Applied) => return Ok(()),
                            Ok(MutationStatus::Rejected) => {
                                return Err(DeleteError::MutationRejected);
                            }
                            Ok(MutationStatus::Pending) => {}
                            Err(_) => return Err(DeleteError::Unknown),
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                })
                .await
                .unwrap_or(Err(DeleteError::Unknown))
            }
            Err(error) => Err(error),
        };
        if reserved
            && matches!(&result, Err(error) if !matches!(error, DeleteError::Unknown | DeleteError::Auth(_)))
        {
            self.history_deletions.0.lock().unwrap().remove(&address);
        }
        result
    }

    /// Читает серверный статус команды, сохраняя исходного владельца из квитанции.
    pub async fn mutation_status(
        &self,
        auth: &Auth,
        ticket: &MutationTicket,
    ) -> Result<MutationStatus, MutationStatusError> {
        let token = auth
            .access_token_for_generation(&ticket.owner, Service::Messenger, ticket.generation)
            .await?;
        let result = self
            .rest
            .mutation_status(&ticket.owner, &token, ticket.id)
            .await;
        auth.with_active_generation(&ticket.owner, ticket.generation, || ())?;
        result
    }
}
