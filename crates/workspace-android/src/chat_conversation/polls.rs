//! Передаёт Android карточки опросов, повтор отправки и действия в подтверждённой теме.

use super::{ChatConversation, CurrentPlainSendTarget};
use crate::{
    profile::ProfileServices,
    sections::{SectionReadError, SectionWriteError, parse_resource},
};
use std::sync::{Arc, Weak};
use tokio::sync::Mutex;
use workspace_core::{
    context::{OwnerContext as CoreOwner, SessionGeneration},
    messenger::{
        message_actions::{
            MessageTarget, PollOption, PollVote, PollVotersError, PollVotersQuery, VoteError,
            poll_option_voters,
        },
        polls::{PollDisplay, poll_display},
        send::{PreparedPoll, SendError},
    },
    storage::{HistoryMessage, HistoryScope, MessageBody},
};

/// Опрос с подтверждёнными вопросами и доступностью голоса.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatPoll {
    pub questions: Vec<ChatPollQuestion>, // Вопросы в серверном порядке.
    pub can_vote: bool,                   // Core допускает голосование в этом снимке.
}

/// Вопрос из опубликованного опроса.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatPollQuestion {
    pub id: String,                   // UUID вопроса.
    pub text: String,                 // Обычный текст.
    pub options: Vec<ChatPollChoice>, // Варианты ответа.
}

/// Один вариант для отображения и точного действия.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatPollChoice {
    pub id: String,               // UUID варианта.
    pub text: String,             // Обычный текст варианта.
    pub selected: bool,           // Подтверждённый выбор пользователя.
    pub can_inspect_voters: bool, // Серверное состояние позволяет открыть список участников.
}

/// Страница голосовавших, если Core подтвердил соответствующее право.
#[derive(uniffi::Record)]
pub struct ChatPollVotersPage {
    pub voters: Vec<ChatPollVoter>, // Участники в порядке серверной страницы.
    pub next_page_marker: Option<String>, // None после последней страницы.
}

/// Подтверждённое имя участника или раскрытый UUID для ключа строки.
#[derive(uniffi::Record)]
pub struct ChatPollVoter {
    pub id: String,           // UUID идентичности для ключа строки.
    pub name: Option<String>, // Видимое имя при доступе к справочнику.
}

/// Одна неизменная попытка отправки. Повтор сохраняет исходные UUID опроса.
#[derive(uniffi::Object)]
pub struct ChatPreparedPoll {
    profile: Weak<ProfileServices>,   // Точный объект открытого профиля.
    owner: CoreOwner,                 // Точный владелец, создавший попытку.
    generation: SessionGeneration,    // Вход, в котором подготовлен UUID.
    scope: HistoryScope,              // Исходный экран темы, который Android может переоткрыть.
    target: CurrentPlainSendTarget,   // Подтверждённая открытая тема.
    snapshot: PreparedPoll,           // Готовое тело с UUID, которыми владеет Core.
    confirmed: Mutex<Option<String>>, // Публичный UUID успешной записи.
}

#[uniffi::export(async_runtime = "tokio")]
impl ChatConversation {
    /// Готовит один простой опрос нативной темы без сетевой записи.
    pub async fn prepare_chat_poll(
        &self,
        question: String,
        options: Vec<String>,
    ) -> Result<Arc<ChatPreparedPoll>, SectionWriteError> {
        let services = self.services()?;
        let target = self
            .state
            .lock()
            .await
            .send_target
            .clone()
            .filter(CurrentPlainSendTarget::poll_allowed)
            .ok_or(SectionWriteError::Denied)?;
        let scope = target.history_scope();
        let topic = scope.topic_id.ok_or(SectionWriteError::Denied)?;
        services
            .auth
            .with_confirmed_generation(&self.owner, self.generation, || ())?;
        let options: Vec<_> = options.iter().map(String::as_str).collect();
        let snapshot = PreparedPoll::simple(
            self.owner.clone(),
            self.generation,
            scope.stream_id,
            topic,
            &question,
            &options,
        )
        .ok_or(SectionWriteError::InvalidInput)?;
        self.services()?;
        Ok(Arc::new(ChatPreparedPoll {
            profile: Arc::downgrade(&services),
            owner: self.owner.clone(),
            generation: self.generation,
            scope: self.scope,
            target,
            snapshot,
            confirmed: Mutex::new(None),
        }))
    }

    /// Отправляет подтверждённую форму или повторяет ту же попытку с исходным UUID.
    pub async fn send_chat_poll(
        &self,
        poll: Arc<ChatPreparedPoll>,
    ) -> Result<String, SectionWriteError> {
        let services = self.services()?;
        if !poll.profile.ptr_eq(&Arc::downgrade(&services))
            || self.owner != poll.owner
            || self.generation != poll.generation
            || self.scope != poll.scope
        {
            return Err(SectionWriteError::StaleSession);
        }
        let mut confirmed = poll.confirmed.lock().await;
        self.services()?;
        services
            .auth
            .with_confirmed_generation(&self.owner, self.generation, || ())?;
        let current = services
            .source
            .resolve_current_plain_send(&services.sync, &self.owner, self.generation, self.scope)
            .await?;
        self.services()?;
        if !current.poll_allowed() || !current.same_destination(&poll.target) {
            return Err(SectionWriteError::Conflict);
        }
        services
            .auth
            .with_confirmed_generation(&self.owner, self.generation, || ())?;
        if let Some(id) = &*confirmed {
            return Ok(id.clone());
        }
        let mut closed = self.closed.subscribe();
        let mut profile_closed = services.media_closed.subscribe();
        if *closed.borrow_and_update() || *profile_closed.borrow_and_update() {
            return Err(SectionWriteError::StaleSession);
        }
        let row = tokio::select! {
            biased;
            _ = closed.changed() => return Err(SectionWriteError::StaleSession),
            _ = profile_closed.changed() => return Err(SectionWriteError::StaleSession),
            result = services.source.post_prepared_poll(&services.sync, &self.owner, self.generation, &poll.snapshot) => result.map_err(poll_send_error)?,
        };
        let id = row.id.to_string();
        *confirmed = Some(id.clone());
        self.services()?;
        Ok(id)
    }

    /// Сохраняет голос для точного размещения, вопроса и варианта из открытой истории.
    pub async fn vote_in_chat_poll(
        &self,
        message_id: String,
        question_id: String,
        option_id: String,
        selected: bool,
    ) -> Result<(), SectionWriteError> {
        let (mut target, row) = self.scoped_poll_target(&message_id).await?;
        let poll = project_poll(&row, true).ok_or(SectionWriteError::InvalidInput)?;
        if !poll.can_vote {
            return Err(SectionWriteError::Denied);
        }
        target.scope.topic_id = Some(target.topic_id);
        let services = self.services()?;
        services
            .source
            .vote_in_poll(
                &services.sync,
                &self.owner,
                self.generation,
                target,
                PollVote {
                    question_id: parse_resource(&question_id)?,
                    option_id: parse_resource(&option_id)?,
                    selected,
                },
            )
            .await
            .map_err(vote_error)?;
        self.services()?;
        Ok(())
    }

    /// Читает страницу участников только при разрешении Core для выбранного варианта.
    pub async fn load_chat_poll_voters(
        &self,
        message_id: String,
        question_id: String,
        option_id: String,
        page_marker: Option<String>,
    ) -> Result<ChatPollVotersPage, SectionReadError> {
        let (mut target, _) = self
            .scoped_poll_target(&message_id)
            .await
            .map_err(action_read_error)?;
        target.scope.topic_id = Some(target.topic_id);
        let services = self.services()?;
        let mut closed = self.closed.subscribe();
        let mut profile_closed = services.media_closed.subscribe();
        if *closed.borrow_and_update() || *profile_closed.borrow_and_update() {
            return Err(SectionReadError::StaleSession);
        }
        let option = PollOption {
            question_id: parse_resource(&question_id)?,
            option_id: parse_resource(&option_id)?,
        };
        let request = services.source.poll_voters_with_names(
            &services.sync,
            &self.owner,
            self.generation,
            target,
            PollVotersQuery {
                option,
                page_marker: page_marker.as_deref().map(parse_resource).transpose()?,
                limit: Some(30),
            },
        );
        let page = tokio::select! {
            biased;
            _ = closed.changed() => return Err(SectionReadError::StaleSession),
            _ = profile_closed.changed() => return Err(SectionReadError::StaleSession),
            result = request => result.map_err(voters_error)?,
        };
        let (_, row) = self
            .scoped_poll_target(&message_id)
            .await
            .map_err(action_read_error)?;
        if !matches!(&row.body, MessageBody::Poll(payload) if poll_option_voters(payload, option).is_some())
        {
            return Err(SectionReadError::NotFound);
        }
        Ok(ChatPollVotersPage {
            voters: page
                .voters
                .into_iter()
                .map(|voter| ChatPollVoter {
                    id: voter.id.to_string(),
                    name: voter.name,
                })
                .collect(),
            next_page_marker: page.next_page_marker.map(|id| id.to_string()),
        })
    }
}

impl ChatConversation {
    /// Повторно проверяет окно и отказ после начала удаления перед действием над опросом.
    async fn scoped_poll_target(
        &self,
        id: &str,
    ) -> Result<(MessageTarget, HistoryMessage), SectionWriteError> {
        let (target, row) = self.scoped_action_target(id, native_poll).await?;
        let services = self.services()?;
        if services
            .source
            .awaits_history_deletion(&self.owner, self.generation, row.id)
        {
            return Err(SectionWriteError::NotFound);
        }
        Ok((target, row))
    }
}

/// Разрешает только нативный опрос в подтверждённом окне, отдельно от правил автоотметки.
fn native_poll(row: &HistoryMessage) -> bool {
    row.metadata.native_source == Some(true) && matches!(row.body, MessageBody::Poll(_))
}

/// Делит явный отказ создания и неопределённый ответ, допускающий повтор того же снимка.
fn poll_send_error(error: SendError) -> SectionWriteError {
    match error {
        SendError::InvalidInput => SectionWriteError::InvalidInput,
        SendError::EncryptionUnavailable | SendError::Rejected(401 | 403) => {
            SectionWriteError::Denied
        }
        SendError::Rejected(404) => SectionWriteError::NotFound,
        SendError::Rejected(_) => SectionWriteError::Conflict,
        SendError::Unknown => SectionWriteError::UnknownOutcome,
    }
}

/// Переносит подготовленную Core карточку в типы UniFFI.
pub(super) fn project_poll(row: &HistoryMessage, actions_ready: bool) -> Option<ChatPoll> {
    let actions_available = actions_ready && native_poll(row);
    let MessageBody::Poll(payload) = &row.body else {
        return None;
    };
    let PollDisplay {
        questions,
        can_vote,
    } = poll_display(payload)?;
    Some(ChatPoll {
        questions: questions
            .into_iter()
            .map(|question| ChatPollQuestion {
                id: question.id.to_string(),
                text: question.text,
                options: question
                    .options
                    .into_iter()
                    .map(|choice| ChatPollChoice {
                        id: choice.id.to_string(),
                        text: choice.text,
                        selected: choice.selected,
                        can_inspect_voters: actions_available && choice.can_inspect_voters,
                    })
                    .collect(),
            })
            .collect(),
        can_vote: actions_available && can_vote,
    })
}

/// Переносит отказ или неопределённый ответ операции голоса.
fn vote_error(error: VoteError) -> SectionWriteError {
    match error {
        VoteError::Auth(error) => SectionWriteError::from(error),
        VoteError::InvalidTarget => SectionWriteError::InvalidInput,
        VoteError::Access(error) => SectionReadError::from(error).into(),
        VoteError::Rejected(401 | 403) => SectionWriteError::Denied,
        VoteError::Rejected(_) => SectionWriteError::Conflict,
        VoteError::Source(_) | VoteError::Sync(_) => SectionWriteError::UnknownOutcome,
    }
}

/// Сохраняет отказ доступа к личным данным участников.
fn voters_error(error: PollVotersError) -> SectionReadError {
    match error {
        PollVotersError::Auth(error) => error.into(),
        PollVotersError::InvalidQuery => SectionReadError::InvalidInput,
        PollVotersError::Forbidden => SectionReadError::Denied,
        PollVotersError::Unavailable => SectionReadError::NotFound,
        PollVotersError::Source(_) | PollVotersError::Sync(_) => SectionReadError::Unavailable,
    }
}

/// Переносит результат локальной проверки строки в ошибку чтения участников.
fn action_read_error(error: SectionWriteError) -> SectionReadError {
    match error {
        SectionWriteError::StaleSession => SectionReadError::StaleSession,
        SectionWriteError::Denied => SectionReadError::Denied,
        SectionWriteError::InvalidInput => SectionReadError::InvalidInput,
        SectionWriteError::NotFound => SectionReadError::NotFound,
        _ => SectionReadError::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;
    use workspace_core::storage::{HistoryMetadata, HistoryTime};

    /// Сохраняет вопросы и выбор при снятии допуска, в том числе для внешнего источника.
    #[test]
    fn poll_actions_follow_the_confirmed_native_row() {
        let question = Uuid::from_u128(1);
        let option = Uuid::from_u128(2);
        let mut row = HistoryMessage {
            id: Uuid::from_u128(3),
            stream_id: Uuid::from_u128(4),
            topic_id: Uuid::from_u128(5),
            body: MessageBody::Poll(json!({
                "kind":"poll","is_anonymous":false,"results_visibility":"always","allow_revote":true,"multiple_answers":false,
                "questions":[{"uuid":question,"text":"Когда?","options":[{"uuid":option,"text":"Сегодня"},{"uuid":Uuid::from_u128(6),"text":"Завтра"}]}],
                "_poll_state":{"is_closed":false,"my_votes":[{"question_uuid":question,"option_uuids":[option]}],
                    "questions":[{"question_uuid":question,"option_counts":{(option.to_string()):1}}]}
            })),
            metadata: HistoryMetadata {
                author_id: None,
                created_at: HistoryTime::parse("2026-10-14T12:00:00Z").unwrap(),
                updated_at: None,
                native_source: Some(true),
            },
            reactions: Vec::new(),
            read: None,
            starred: None,
        };
        let available = project_poll(&row, true).unwrap();
        assert!(available.can_vote && available.questions[0].options[0].can_inspect_voters);
        for (native, actions_ready) in [(Some(true), false), (Some(false), true), (None, true)] {
            row.metadata.native_source = native;
            let visible = project_poll(&row, actions_ready).unwrap();
            assert_eq!(visible.questions[0].text, "Когда?");
            assert!(visible.questions[0].options[0].selected);
            assert!(!visible.can_vote && !visible.questions[0].options[0].can_inspect_voters);
        }
    }
}
