//! Выполняет адресные действия над сообщениями и читает списки голосовавших.

use std::{collections::HashSet, future::poll_fn, pin::pin, task::Poll};

use reqwest::{StatusCode, header::ACCEPT};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    auth::Auth,
    context::{OwnerContext, SessionGeneration},
    messenger::{
        history::OpenHistoryError,
        message_actions::{
            DeleteError, MessageTarget, PollVote, PollVotersError, PollVotersPage, PollVotersQuery,
            StarError, VoteError,
        },
        send::SendError,
    },
    runtime::SourceError,
    storage::{HistoryMessage, MessageBody},
};

use super::{
    MESSAGES_PATH, RestClient, WireHistoryMessage, check_explicit_owner, check_status,
    encrypted_payload, mutations::mutation_id, parse_uuid, read_bounded_response, request_error,
    workspace_origin,
};

impl RestClient {
    /// Читает страницу по публичному UUID размещения и связывает запрос с исходной сессией.
    pub(in crate::messenger) async fn poll_voters(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        token: &str,
        target: MessageTarget,
        query: PollVotersQuery,
    ) -> Result<PollVotersPage, PollVotersError> {
        let path = format!("{MESSAGES_PATH}{}/poll_voters/", target.message_id);
        let mut request = self.request(owner, token, &path)?.query(&[
            ("question_uuid", query.option.question_id),
            ("option_uuid", query.option.option_id),
        ]);
        if let Some(marker) = query.page_marker {
            request = request.query(&[("page_marker", marker)]);
        }
        if let Some(limit) = query.limit {
            request = request.query(&[("page_limit", limit)]);
        }
        let mut response = pin!(read_bounded_response(request, 32 * 1024));
        let response = poll_fn(|context| {
            match auth.with_active_generation(owner, generation, || response.as_mut().poll(context))
            {
                Ok(Poll::Ready(result)) => Poll::Ready(result.map_err(PollVotersError::from)),
                Ok(Poll::Pending) => Poll::Pending,
                Err(error) => Poll::Ready(Err(error.into())),
            }
        })
        .await?;
        if response.status == StatusCode::FORBIDDEN {
            return Err(PollVotersError::Forbidden);
        }
        if matches!(
            response.status,
            StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND
        ) {
            return Err(PollVotersError::Unavailable);
        }
        check_status(response.status)?;
        let body = response.body.ok_or(SourceError::InvalidResponse)?;
        Ok(decode_poll_voters(
            &body,
            response.pagination_marker.as_deref(),
            query,
        )?)
    }

    /// Подтверждает нативную открытую проекцию независимо от разрешения отправлять сообщения в тему.
    pub(in crate::messenger) async fn check_poll_vote_target(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
    ) -> Result<bool, OpenHistoryError> {
        let topic = self
            .topic_access(owner, token, target.scope.stream_id, target.topic_id)
            .await?;
        check_explicit_owner(
            owner,
            topic.project_id.as_deref(),
            topic.user_uuid.as_deref(),
        )?;
        let stream = self
            .stream_access(owner, token, target.scope.stream_id)
            .await?;
        check_explicit_owner(
            owner,
            stream.project_id.as_deref(),
            stream.user_uuid.as_deref(),
        )?;
        Ok(!stream.is_archived
            && stream.direct_user_uuid.is_none()
            && stream
                .source_name
                .as_deref()
                .is_none_or(|source| source == "native")
            && stream.encryption == Some(Value::Bool(false)))
    }

    /// Устанавливает один выбор и проверяет адрес, формат и владельца ответного снимка.
    pub(in crate::messenger) async fn vote_in_poll(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        token: &str,
        target: MessageTarget,
        vote: PollVote,
    ) -> Result<HistoryMessage, VoteError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(&format!(
            "{MESSAGES_PATH}{}/actions/vote/invoke",
            target.message_id
        ));
        let request = self
            .send
            .post(url)
            .header(ACCEPT, "application/json")
            .header(super::CALL_CARDS_HEADER, "1")
            .bearer_auth(token)
            .json(&serde_json::json!({
                "question_uuid": vote.question_id,
                "option_uuid": vote.option_id,
                "selected": vote.selected,
            }))
            .send();
        let mut request = pin!(request);
        let response = poll_fn(|context| {
            match auth.with_active_generation(owner, generation, || request.as_mut().poll(context))
            {
                Ok(Poll::Ready(result)) => {
                    Poll::Ready(result.map_err(request_error).map_err(VoteError::from))
                }
                Ok(Poll::Pending) => Poll::Pending,
                Err(error) => Poll::Ready(Err(error.into())),
            }
        })
        .await?;
        let status = response.status();
        if status.is_client_error() {
            return Err(VoteError::Rejected(status.as_u16()));
        }
        check_status(status)?;
        if status != StatusCode::OK {
            return Err(SourceError::InvalidResponse.into());
        }
        let row: WireHistoryMessage = response.json().await.map_err(request_error)?;
        check_explicit_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref())?;
        let state = row
            .poll_state
            .as_ref()
            .ok_or(SourceError::InvalidResponse)?;
        if row.uuid != target.message_id
            || row.stream_uuid != target.scope.stream_id
            || row.topic_uuid != target.topic_id
            || row.author_uuid.is_nil()
            || row
                .source_name
                .as_deref()
                .is_some_and(|source| source != "native")
            || row.payload.kind != "poll"
            || state.get("revision").and_then(Value::as_u64).is_none()
            || state.get("is_closed").and_then(Value::as_bool).is_none()
            || state.get("voter_count").and_then(Value::as_u64).is_none()
            || state.get("questions").and_then(Value::as_array).is_none()
            || state.get("my_votes").and_then(Value::as_array).is_none()
        {
            return Err(SourceError::InvalidResponse.into());
        }
        Ok(row
            .into_history(owner, target.scope.stream_id)?
            .ok_or(SourceError::InvalidResponse)?)
    }

    /// Отправляет ровно один POST без тела и проверяет только целевой личный флаг.
    pub(in crate::messenger) async fn set_message_star(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
        starred: bool,
    ) -> Result<(), StarError> {
        let action = if starred { "star" } else { "unstar" };
        let mut url = workspace_origin(owner)?;
        url.set_path(&format!(
            "{MESSAGES_PATH}{}/actions/{action}/invoke",
            target.message_id
        ));
        let response = self
            .send
            .post(url)
            .header(ACCEPT, "application/json")
            .header(super::CALL_CARDS_HEADER, "1")
            .bearer_auth(token)
            .send()
            .await
            .map_err(request_error)?;
        match response.status() {
            StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND => {
                return Err(StarError::Rejected(response.status().as_u16()));
            }
            status => check_status(status)?,
        }
        let row: WireStarMessage = response.json().await.map_err(request_error)?;
        if row.checked_star(owner, target)? != starred {
            return Err(SourceError::InvalidResponse.into());
        }
        Ok(())
    }

    /// Читает точный флаг после конфликтующей квитанции или события.
    pub(in crate::messenger) async fn message_star(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
    ) -> Result<Option<bool>, SourceError> {
        let response = self
            .request(
                owner,
                token,
                &format!("{MESSAGES_PATH}{}", target.message_id),
            )?
            .send()
            .await
            .map_err(request_error)?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
        ) {
            return Ok(None);
        }
        check_status(response.status())?;
        let row: WireStarMessage = response.json().await.map_err(request_error)?;
        row.checked_star(owner, target).map(Some)
    }

    /// Читает исходное нативное сообщение по подтверждённому размещению и проверяет автора.
    pub(in crate::messenger) async fn encrypted_edit_source(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
    ) -> Result<HistoryMessage, OpenHistoryError> {
        self.native_edit_source(owner, token, target, "e2ee").await
    }

    /// Читает обычный Markdown из точного нативного размещения текущего автора.
    pub(in crate::messenger) async fn markdown_edit_source(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
    ) -> Result<HistoryMessage, OpenHistoryError> {
        self.native_edit_source(owner, token, target, "markdown")
            .await
    }

    /// Проверяет автора, тип и адрес источника правки.
    async fn native_edit_source(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
        kind: &str,
    ) -> Result<HistoryMessage, OpenHistoryError> {
        let response = self
            .request(
                owner,
                token,
                &format!("{MESSAGES_PATH}{}", target.message_id),
            )?
            .send()
            .await
            .map_err(request_error)?;
        match response.status() {
            StatusCode::NOT_FOUND => return Err(OpenHistoryError::MessageMissing),
            StatusCode::FORBIDDEN => return Err(OpenHistoryError::AccessLost),
            status => check_status(status)?,
        }
        let row: WireHistoryMessage = response.json().await.map_err(request_error)?;
        check_explicit_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref())?;
        if !matches_native_edit_target(owner, target, &row, kind) {
            return Err(OpenHistoryError::MessageMissing);
        }
        row.into_history(owner, target.scope.stream_id)?
            .ok_or(OpenHistoryError::MessageMissing)
    }

    /// Отправляет единственный PUT с конвертом и сверяет подтверждённое обновление.
    pub(in crate::messenger) async fn edit_encrypted_once(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
        key_id: Uuid,
        ciphertext: &str,
    ) -> Result<HistoryMessage, SendError> {
        let message = self
            .edit_native_once(
                owner,
                token,
                target,
                "e2ee",
                encrypted_payload(key_id, ciphertext),
            )
            .await?;
        match &message.body {
            MessageBody::Encrypted {
                key_id: received_key,
                ciphertext: received_text,
            } if *received_key == key_id && received_text == ciphertext => Ok(message),
            _ => Err(SendError::Unknown),
        }
    }

    /// Отправляет единственный PUT с готовым Markdown и сверяет подтверждённое тело.
    pub(in crate::messenger) async fn edit_markdown_once(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
        markdown: &str,
    ) -> Result<HistoryMessage, SendError> {
        let payload = serde_json::json!({"kind": "markdown", "content": markdown});
        let message = self
            .edit_native_once(owner, token, target, "markdown", payload)
            .await?;
        if message.body.markdown() == Some(markdown) {
            return Ok(message);
        }
        Err(SendError::Unknown)
    }

    /// Передаёт подготовленное тело и принимает только ответ исходного размещения и типа.
    async fn edit_native_once(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
        kind: &str,
        payload: Value,
    ) -> Result<HistoryMessage, SendError> {
        let mut url = workspace_origin(owner).map_err(|_| SendError::InvalidInput)?;
        url.set_path(&format!("{MESSAGES_PATH}{}", target.message_id));
        let response = self
            .send
            .put(url)
            .header(ACCEPT, "application/json")
            .header(super::CALL_CARDS_HEADER, "1")
            .bearer_auth(token)
            .json(&serde_json::json!({"payload": payload}))
            .send()
            .await
            .map_err(|_| SendError::Unknown)?;
        let status = response.status();
        if status.is_client_error()
            && !matches!(
                status,
                StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
            )
        {
            return Err(SendError::Rejected(status.as_u16()));
        }
        if status != StatusCode::OK {
            return Err(SendError::Unknown);
        }
        let row: WireHistoryMessage = response.json().await.map_err(|_| SendError::Unknown)?;
        if check_explicit_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref()).is_err()
            || !matches_native_edit_target(owner, target, &row, kind)
        {
            return Err(SendError::Unknown);
        }
        row.into_history(owner, target.scope.stream_id)
            .map_err(|_| SendError::Unknown)?
            .ok_or(SendError::Unknown)
    }

    /// Подтверждает точное размещение, автора и формат по ответам API владельца.
    pub(in crate::messenger) async fn check_deletable_message(
        &self,
        owner: &OwnerContext,
        token: &str,
        target: MessageTarget,
    ) -> Result<(), DeleteError> {
        let stream = self
            .stream_access(owner, token, target.scope.stream_id)
            .await?;
        check_explicit_owner(
            owner,
            stream.project_id.as_deref(),
            stream.user_uuid.as_deref(),
        )?;
        let valid_kind = stream.is_direct()
            || (target.scope.topic_id.is_some()
                && !stream.private
                && stream.direct_user_uuid.is_none());
        if !valid_kind
            || stream.is_archived
            || stream
                .source_name
                .as_deref()
                .is_some_and(|source| source != "native")
            || stream.encryption != Some(Value::Bool(false))
        {
            return Err(DeleteError::Unsupported);
        }
        let topic = self
            .topic_access(owner, token, target.scope.stream_id, target.topic_id)
            .await?;
        check_explicit_owner(
            owner,
            topic.project_id.as_deref(),
            topic.user_uuid.as_deref(),
        )?;

        let response = self
            .request(
                owner,
                token,
                &format!("{MESSAGES_PATH}{}", target.message_id),
            )?
            .send()
            .await
            .map_err(request_error)?;
        match response.status() {
            StatusCode::FORBIDDEN => return Err(DeleteError::Forbidden),
            StatusCode::NOT_FOUND => return Err(DeleteError::MessageUnavailable),
            status => check_status(status)?,
        }
        let row: WireHistoryMessage = response.json().await.map_err(request_error)?;
        check_explicit_owner(owner, row.project_id.as_deref(), row.user_uuid.as_deref())?;
        if row.uuid != target.message_id
            || row.stream_uuid != target.scope.stream_id
            || row.topic_uuid != target.topic_id
        {
            return Err(DeleteError::MessageUnavailable);
        }
        let author = parse_uuid(&owner.user_id).ok_or(SourceError::InvalidResponse)?;
        if row.author_uuid != author {
            return Err(DeleteError::NotAuthor);
        }
        if row
            .source_name
            .as_deref()
            .is_some_and(|source| source != "native")
            || row.payload.kind != "markdown"
            || !matches!(row.payload.content, Some(Value::String(_)))
        {
            return Err(DeleteError::Unsupported);
        }
        Ok(())
    }

    /// Отправляет DELETE без повтора и различает применение, приём в очередь и отказ.
    pub(in crate::messenger) async fn delete_message_once(
        &self,
        owner: &OwnerContext,
        token: &str,
        message_id: Uuid,
    ) -> Result<Option<Uuid>, DeleteError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(&format!("{MESSAGES_PATH}{message_id}"));
        let response = self
            .send
            .delete(url)
            .header(ACCEPT, "application/json")
            .header(super::CALL_CARDS_HEADER, "1")
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| DeleteError::Unknown)?;

        match response.status() {
            StatusCode::OK | StatusCode::NO_CONTENT => {
                mutation_id(response.headers()).map_err(|_| DeleteError::Unknown)
            }
            StatusCode::FORBIDDEN => Err(DeleteError::Forbidden),
            StatusCode::NOT_FOUND => Err(DeleteError::MessageUnavailable),
            status if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT => {
                Err(DeleteError::Rejected(status.as_u16()))
            }
            _ => Err(DeleteError::Unknown),
        }
    }
}

/// Сверяет нативный формат, автора и полное размещение для запроса правки.
fn matches_native_edit_target(
    owner: &OwnerContext,
    target: MessageTarget,
    row: &WireHistoryMessage,
    kind: &str,
) -> bool {
    row.uuid == target.message_id
        && row.stream_uuid == target.scope.stream_id
        && row.topic_uuid == target.topic_id
        && row
            .source_name
            .as_deref()
            .is_none_or(|source| source == "native")
        && row.payload.kind == kind
        && parse_uuid(&owner.user_id) == Some(row.author_uuid)
}

/// Поля квитанции, необходимые для подтверждения личного флага.
#[derive(serde::Deserialize)]
struct WireStarMessage {
    uuid: Uuid,         // Публичный UUID размещения.
    stream_uuid: Uuid,  // Стрим размещения.
    topic_uuid: Uuid,   // Тема размещения.
    project_id: String, // Проект проекции.
    user_uuid: String,  // Владелец проекции.
    starred: bool,      // Подтверждённое сервером состояние отметки.
}

impl WireStarMessage {
    /// Сверяет владельца и размещение, не читая тело и другие поля из квитанции.
    fn checked_star(
        self,
        owner: &OwnerContext,
        target: MessageTarget,
    ) -> Result<bool, SourceError> {
        check_explicit_owner(owner, Some(&self.project_id), Some(&self.user_uuid))?;
        if self.uuid != target.message_id
            || self.stream_uuid != target.scope.stream_id
            || self.topic_uuid != target.topic_id
        {
            return Err(SourceError::InvalidResponse);
        }
        Ok(self.starred)
    }
}

/// Строка серверной страницы с участником, проголосовавшим за выбранный вариант.
#[derive(serde::Deserialize)]
struct WirePollVoter {
    uuid: Uuid, // UUID пользователя проекта.
}

/// Убирает повторяющиеся UUID, сохраняя порядок, и проверяет продвижение курсора.
fn decode_poll_voters(
    body: &[u8],
    marker: Option<&str>,
    query: PollVotersQuery,
) -> Result<PollVotersPage, SourceError> {
    let rows: Vec<WirePollVoter> =
        serde_json::from_slice(body).map_err(|_| SourceError::InvalidResponse)?;
    if rows.len() > usize::from(query.limit.unwrap_or(50))
        || rows.iter().any(|row| row.uuid.is_nil())
    {
        return Err(SourceError::InvalidResponse);
    }
    let mut seen = HashSet::new();
    let mut last = None;
    let voter_ids = rows
        .into_iter()
        .map(|row| row.uuid)
        .filter(|id| query.page_marker.is_none_or(|previous| *id > previous))
        .inspect(|id| last = Some(*id))
        .filter(|id| seen.insert(*id))
        .collect();
    let next_page_marker = match marker {
        Some(marker) => {
            let marker = parse_uuid(marker).ok_or(SourceError::InvalidResponse)?;
            if last != Some(marker) {
                return Err(SourceError::InvalidResponse);
            }
            Some(marker)
        }
        None => None,
    };
    Ok(PollVotersPage {
        voter_ids,
        next_page_marker,
    })
}

#[cfg(test)]
mod poll_voter_tests {
    use super::*;
    use crate::messenger::message_actions::PollOption;

    /// Проверяет исключающий курсор, порядок выдачи и обработку повторных UUID.
    #[test]
    fn poll_voters_page_deduplicates_and_requires_cursor_progress() {
        let previous = Uuid::from_u128(100);
        let first = Uuid::from_u128(101);
        let last = Uuid::from_u128(102);
        let body = serde_json::to_vec(&serde_json::json!([
            {"uuid": previous}, {"uuid": first}, {"uuid": first}, {"uuid": last}
        ]))
        .unwrap();
        let query = PollVotersQuery {
            option: PollOption {
                question_id: Uuid::from_u128(1),
                option_id: Uuid::from_u128(2),
            },
            page_marker: Some(previous),
            limit: Some(5),
        };
        assert_eq!(
            decode_poll_voters(&body, Some(&last.to_string()), query),
            Ok(PollVotersPage {
                voter_ids: vec![first, last],
                next_page_marker: Some(last),
            })
        );
        assert_eq!(
            decode_poll_voters(&body, Some(&previous.to_string()), query),
            Err(SourceError::InvalidResponse)
        );
        assert_eq!(
            decode_poll_voters(br#"[{"uuid":"invalid"}]"#, None, query),
            Err(SourceError::InvalidResponse)
        );
    }
}
