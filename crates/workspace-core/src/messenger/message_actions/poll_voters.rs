//! Описывает чтение голосовавших и проверяет доступность результатов конкретного вопроса.

use std::{collections::HashSet, time::SystemTime};

use chrono::{DateTime, Utc};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    messenger::MessengerSource,
    runtime::SourceError,
    storage::PollPlacementFence,
    sync::{Sync, SyncError},
};

use super::MessageTarget;

/// Выбирает вариант в одном из вопросов опроса.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PollOption {
    pub question_id: Uuid, // UUID вопроса из серверного тела.
    pub option_id: Uuid,   // UUID варианта из этого вопроса.
}

/// Параметры одной страницы голосовавших.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PollVotersQuery {
    pub option: PollOption,        // Точный вопрос и вариант.
    pub page_marker: Option<Uuid>, // Последний UUID уже прочитанной страницы или превью.
    pub limit: Option<u8>,         // Размер страницы от 1 до 100, по умолчанию 50.
}

/// Страница голосовавших за один вариант.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PollVotersPage {
    pub voter_ids: Vec<Uuid>,           // UUID участников в порядке ответа.
    pub next_page_marker: Option<Uuid>, // Исключающий курсор, если сервер видит продолжение.
}

/// Имя участника, сверенное со справочником текущего аккаунта.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PollVoter {
    pub id: Uuid,             // UUID участника из разрешённой страницы.
    pub name: Option<String>, // Доступное имя из справочника, если оно раскрыто.
}

/// Страница с разрешёнными реквизитами участников.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamedPollVotersPage {
    pub voters: Vec<PollVoter>,         // Участники в серверном порядке.
    pub next_page_marker: Option<Uuid>, // Исключающий курсор продолжения.
}

/// Доступный вариант и серверное превью его голосовавших.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PollOptionVoters {
    pub count: u64,          // Общее число голосов за вариант.
    pub deadline_only: bool, // Только местные часы считают срок истекшим.
    pub preview: Vec<Uuid>,  // До 20 уникальных UUID из начала списка в серверном порядке.
}

/// Причина, по которой не удалось показать страницу голосовавших.
#[derive(Debug, Error)]
pub enum PollVotersError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход завершился или сменился.
    #[error("invalid poll voters query")]
    InvalidQuery, // Параметры запроса не соответствуют контракту.
    #[error("poll voter identities are unavailable")]
    Unavailable, // Размещение исчезло или недоступно текущему владельцу.
    #[error("the server forbids this poll voter list")]
    Forbidden, // Сервер отказал в чтении голосовавших выбранного вопроса.
    #[error(transparent)]
    Source(#[from] SourceError), // Сбой транспорта или несогласованный ответ.
    #[error(transparent)]
    Sync(#[from] SyncError), // Не удалось перечитать локальную историю.
}

/// Читает серверное превью, если текущий участник имеет право видеть имена в вопросе.
pub fn poll_option_voters(payload: &Value, option: PollOption) -> Option<PollOptionVoters> {
    if payload.get("is_anonymous")?.as_bool()?
        || option.question_id.is_nil()
        || option.option_id.is_nil()
    {
        return None;
    }
    let question = payload
        .get("questions")?
        .as_array()?
        .iter()
        .find(|question| uuid_field(question, "uuid") == Some(option.question_id))?;
    if !question
        .get("options")?
        .as_array()?
        .iter()
        .any(|entry| uuid_field(entry, "uuid") == Some(option.option_id))
    {
        return None;
    }

    let state = payload.get("_poll_state")?;
    let is_closed = state.get("is_closed")?.as_bool()?;
    let preview_allowed = match payload.get("results_visibility")?.as_str()? {
        "always" => true,
        "after_vote" => {
            let voted = state
                .get("my_votes")
                .and_then(Value::as_array)
                .is_some_and(|votes| {
                    votes.iter().any(|vote| {
                        uuid_field(vote, "question_uuid") == Some(option.question_id)
                            && vote
                                .get("option_uuids")
                                .and_then(Value::as_array)
                                .is_some_and(|choices| {
                                    choices.iter().any(|choice| value_uuid(choice).is_some())
                                })
                    })
                });
            is_closed || voted
        }
        _ => return None,
    };
    if !preview_allowed && !deadline_reached(payload) {
        return None;
    }

    let summary = state
        .get("questions")?
        .as_array()?
        .iter()
        .find(|question| uuid_field(question, "question_uuid") == Some(option.question_id))?;
    let option_key = option.option_id.to_string();
    let count = summary.get("option_counts")?.get(&option_key)?.as_u64()?;
    let mut seen = HashSet::new();
    // Локальные часы разрешают начать серверное чтение. Для показа превью нужен доступ из снимка.
    let preview = preview_allowed
        .then(|| summary.get("option_voter_previews"))
        .flatten()
        .and_then(|previews| previews.get(&option_key))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(20)
        .filter_map(value_uuid)
        .filter(|id| seen.insert(*id))
        .take(count.min(20) as usize)
        .collect();
    Some(PollOptionVoters {
        count,
        deadline_only: !preview_allowed,
        preview,
    })
}

/// Сравнивает серверный срок с текущим временем, сохраняя часовой пояс срока.
fn deadline_reached(payload: &Value) -> bool {
    let now: DateTime<Utc> = SystemTime::now().into();
    payload
        .get("closes_at")
        .and_then(Value::as_str)
        .and_then(|date| DateTime::parse_from_rfc3339(date).ok())
        .is_some_and(|date| date.with_timezone(&Utc) <= now)
}

/// Читает непустой UUID из поля серверного объекта.
fn uuid_field(value: &Value, key: &str) -> Option<Uuid> {
    value_uuid(value.get(key)?)
}

/// Разбирает непустой UUID из строкового значения.
fn value_uuid(value: &Value) -> Option<Uuid> {
    value
        .as_str()?
        .parse::<Uuid>()
        .ok()
        .filter(|id| !id.is_nil())
}

impl MessengerSource {
    /// Читает одну страницу в исходном входе и повторно сверяет её с доступной строкой.
    pub async fn poll_voters(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        query: PollVotersQuery,
    ) -> Result<PollVotersPage, PollVotersError> {
        self.confirmed_poll_voters(sync, owner, generation, target, query)
            .await
            .map(|(page, _)| page)
    }

    /// Загружает имена только для участников страницы с действующим допуском Core.
    pub async fn poll_voters_with_names(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        query: PollVotersQuery,
    ) -> Result<NamedPollVotersPage, PollVotersError> {
        let (page, placement) = self
            .confirmed_poll_voters(sync, owner, generation, target, query)
            .await?;
        let mut voters = Vec::with_capacity(page.voter_ids.len());
        for id in page.voter_ids {
            check_placement(sync, owner, generation, target, query.option, &placement)?;
            let name = self
                .reference_user_profile(sync, owner, generation, id)
                .await
                .ok()
                .flatten()
                .map(|profile| profile.display_name);
            voters.push(PollVoter { id, name });
        }
        check_placement(sync, owner, generation, target, query.option, &placement)?;
        Ok(NamedPollVotersPage {
            voters,
            next_page_marker: page.next_page_marker,
        })
    }

    /// Возвращает страницу вместе с исходным допуском для следующих шагов чтения.
    async fn confirmed_poll_voters(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        target: MessageTarget,
        query: PollVotersQuery,
    ) -> Result<(PollVotersPage, (i64, PollPlacementFence)), PollVotersError> {
        if !target.is_valid()
            || query.option.question_id.is_nil()
            || query.option.option_id.is_nil()
            || query.page_marker.is_some_and(|marker| marker.is_nil())
            || query.limit.is_some_and(|limit| !(1..=100).contains(&limit))
        {
            return Err(PollVotersError::InvalidQuery);
        }

        let auth = sync.auth();
        let placement = poll_placement(sync, owner, generation, target, query.option)?
            .ok_or(PollVotersError::Unavailable)?;
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        check_placement(sync, owner, generation, target, query.option, &placement)?;
        let result = self
            .rest
            .poll_voters(auth, owner, generation, &token, target, query)
            .await;
        check_placement(sync, owner, generation, target, query.option, &placement)?;
        Ok((result?, placement))
    }
}

/// Читает версию доступности и точное разрешённое размещение опроса.
fn poll_placement(
    sync: &Sync,
    owner: &OwnerContext,
    generation: SessionGeneration,
    target: MessageTarget,
    option: PollOption,
) -> Result<Option<(i64, PollPlacementFence)>, PollVotersError> {
    sync.auth()
        .with_active_generation(owner, generation, || {
            let storage = sync.storage();
            let revision = storage.media_access_revision(owner, target.scope)?;
            let placement = storage.prepare_poll_voters(owner, target, option)?;
            Ok::<_, SyncError>(placement.map(|placement| (revision, placement)))
        })?
        .map_err(PollVotersError::from)
}

/// Отклоняет имена после смены входа, доступа или публикации опроса.
fn check_placement(
    sync: &Sync,
    owner: &OwnerContext,
    generation: SessionGeneration,
    target: MessageTarget,
    option: PollOption,
    expected: &(i64, PollPlacementFence),
) -> Result<(), PollVotersError> {
    if poll_placement(sync, owner, generation, target, option)?.as_ref() != Some(expected) {
        return Err(PollVotersError::Unavailable);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Строит снимок со вторым вопросом, для которого сервер прислал превью с повтором.
    fn payload() -> (Value, PollOption, Vec<Uuid>) {
        let first = Uuid::from_u128(10);
        let question_id = Uuid::from_u128(11);
        let option_id = Uuid::from_u128(12);
        let voters = vec![Uuid::from_u128(20), Uuid::from_u128(21)];
        let snapshot = json!({
            "results_visibility": "after_vote",
            "is_anonymous": false,
            "multiple_answers": true,
            "questions": [{"uuid": first, "options": []}, {
                "uuid": question_id, "options": [{"uuid": option_id}],
            }],
            "_poll_state": {
                "is_closed": false,
                "my_votes": [{"question_uuid": first, "option_uuids": [Uuid::from_u128(30)]}],
                "questions": [{"question_uuid": first}, {
                    "question_uuid": question_id,
                    "option_counts": {(option_id.to_string()): 3},
                    "option_voter_previews": {
                        (option_id.to_string()): [voters[0], voters[1], voters[0]],
                    },
                }],
            },
        });
        (
            snapshot,
            PollOption {
                question_id,
                option_id,
            },
            voters,
        )
    }

    /// Проверяет доступ по каждому вопросу и исчезновение имён после снятия голоса.
    #[test]
    fn poll_voters_privacy_is_per_question() {
        let (mut payload, option, voters) = payload();
        assert_eq!(poll_option_voters(&payload, option), None);

        payload["_poll_state"]["my_votes"] = json!([
            {"question_uuid": option.question_id, "option_uuids": [option.option_id]}
        ]);
        assert_eq!(
            poll_option_voters(&payload, option),
            Some(PollOptionVoters {
                count: 3,
                deadline_only: false,
                preview: voters.clone()
            })
        );

        payload["_poll_state"]["my_votes"] = json!([]);
        assert_eq!(poll_option_voters(&payload, option), None);
        payload["_poll_state"]["is_closed"] = json!(true);
        assert_eq!(
            poll_option_voters(&payload, option),
            Some(PollOptionVoters {
                count: 3,
                deadline_only: false,
                preview: voters
            })
        );
        payload["is_anonymous"] = json!(true);
        assert_eq!(poll_option_voters(&payload, option), None);
    }

    /// Проверяет, что после локального истечения срока имена приходят только с сервера.
    #[test]
    fn expired_poll_voters_wait_for_server_before_showing_preview() {
        let (mut payload, option, _) = payload();
        payload["closes_at"] = json!("2000-01-01T10:00:00+03:00");
        assert_eq!(
            poll_option_voters(&payload, option),
            Some(PollOptionVoters {
                count: 3,
                deadline_only: true,
                preview: Vec::new()
            })
        );
    }
}
