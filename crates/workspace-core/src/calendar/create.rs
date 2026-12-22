//! Создаёт разовое личное событие и сверяет неизвестный итог записи по UUID.
//! Черновик хранит неизменяемые поля, которые используются при повторе.

use reqwest::{StatusCode, header::ACCEPT};
use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;

use super::{
    CALENDARS_PATH, CalendarClient, CalendarError, CalendarEvent, CalendarRow, EVENTS_PATH,
    EventRow, check_status, map_transport, utc_key, valid_interval,
};
use crate::{
    auth::{AuthError, Service, SessionStatus},
    context::{OwnerContext, SessionGeneration},
    workspace_direct::https_origin,
};

/// Проверенный запрос на создание одного события с клиентским UUID.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CalendarEventDraft {
    uuid: Uuid,          // Идентификатор, общий для первой и следующих попыток.
    calendar_uuid: Uuid, // UUID личного календаря владельца.
    #[serde(skip_serializing_if = "Option::is_none")]
    participant_uuids: Option<Vec<Uuid>>, // Приглашённые участники общей встречи.
    #[serde(skip_serializing_if = "Option::is_none")]
    participants_can_edit: Option<bool>, // Разрешение участникам редактировать встречу.
    payload: CreateEventPayload, // Содержимое, которое будет записано.
}

/// Поля разовой встречи для запроса Calendar API.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct CreateEventPayload {
    kind: &'static str, // Указывает API, что создаётся событие.
    title: String,      // Заголовок от 1 до 1024 символов.
    starts_at: String,  // Начало в RFC3339 UTC с суффиксом Z.
    ends_at: String,    // Конец в RFC3339 UTC с суффиксом Z.
}

impl CalendarEventDraft {
    /// Проверяет идентификаторы, заголовок и порядок моментов в UTC.
    pub fn new(
        id: Uuid,
        calendar_id: Uuid,
        title: String,
        starts_at: String,
        ends_at: String,
    ) -> Result<Self, CalendarCreateError> {
        if id.is_nil()
            || calendar_id.is_nil()
            || title.is_empty()
            || title.chars().count() > 1024
            || !valid_interval(&starts_at, &ends_at)
        {
            return Err(CalendarCreateError::Validation);
        }
        Ok(Self {
            uuid: id,
            calendar_uuid: calendar_id,
            participant_uuids: None,
            participants_can_edit: None,
            payload: CreateEventPayload {
                kind: "event",
                title,
                starts_at,
                ends_at,
            },
        })
    }

    /// Создаёт черновик общей встречи с уникальными участниками.
    pub fn with_participants(
        mut self,
        participants: Vec<Uuid>,
        participants_can_edit: bool,
    ) -> Result<Self, CalendarCreateError> {
        let unique: std::collections::HashSet<_> = participants.iter().collect();
        if participants.is_empty()
            || participants.iter().any(Uuid::is_nil)
            || unique.len() != participants.len()
        {
            return Err(CalendarCreateError::Validation);
        }
        self.participant_uuids = Some(participants);
        self.participants_can_edit = Some(participants_can_edit);
        Ok(self)
    }

    /// Возвращает идентификатор попытки и будущего события.
    pub fn id(&self) -> Uuid {
        self.uuid
    }

    /// Проверяет возвращённое событие с учётом разной точности представления UTC.
    fn confirm(&self, event: CalendarEvent) -> Result<CalendarEvent, CalendarCreateError> {
        if self.participant_uuids.is_some()
            && (event.participant_ids.is_none() || event.participants_can_edit.is_none())
        {
            return Err(CalendarCreateError::UnknownOutcome(self.uuid));
        }
        let participants_match = self.participant_uuids.as_ref().is_none_or(|expected| {
            event.participant_ids.as_ref().is_some_and(|actual| {
                actual.iter().collect::<std::collections::HashSet<_>>()
                    == expected.iter().collect::<std::collections::HashSet<_>>()
            })
        });
        if event.id == self.uuid
            && event.calendar_id == self.calendar_uuid
            && event.title == self.payload.title
            && utc_key(&event.starts_at) == utc_key(&self.payload.starts_at)
            && utc_key(&event.ends_at) == utc_key(&self.payload.ends_at)
            && participants_match
            && self
                .participants_can_edit
                .is_none_or(|value| event.participants_can_edit == Some(value))
        {
            Ok(event)
        } else {
            Err(CalendarCreateError::Conflict)
        }
    }
}

/// Ошибки создания без исходного ответа сервера.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum CalendarCreateError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Не удалось получить токен или поколение уже недействительно.
    #[error("the calendar API did not accept the session token")]
    Unauthorized, // Сервер не принял токен текущей сессии.
    #[error("access to the writable personal calendar is denied")]
    Forbidden, // Календарь недоступен для этой операции.
    #[error("the calendar event did not pass validation")]
    Validation, // UUID, заголовок или время некорректны.
    #[error("the calendar API is temporarily unavailable")]
    Unavailable, // Временный сбой до отправки запроса на запись.
    #[error("unexpected response from the calendar API")]
    InvalidResponse, // Ответ нарушает контракт API.
    #[error("the calendar event conflicts with an existing record")]
    Conflict, // Сервер сообщил о конфликте или вернул запись с другими полями.
    #[error("the outcome of creating calendar event {0} could not be confirmed")]
    UnknownOutcome(Uuid), // Для следующей сверки нужен прежний черновик с этим UUID.
}

impl From<CalendarError> for CalendarCreateError {
    /// Переводит ошибки общей операции чтения Calendar API.
    fn from(error: CalendarError) -> Self {
        match error {
            CalendarError::Auth(error) => Self::Auth(error),
            CalendarError::Unauthorized => Self::Unauthorized,
            CalendarError::Forbidden => Self::Forbidden,
            CalendarError::Temporary | CalendarError::TransportSetup => Self::Unavailable,
            CalendarError::InvalidResponse => Self::InvalidResponse,
            CalendarError::Validation => Self::Validation,
        }
    }
}

impl CalendarClient {
    /// Создаёт событие и при неоднозначном ответе сверяет запись до единственного повтора.
    pub async fn create_event(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        draft: &CalendarEventDraft,
    ) -> Result<CalendarEvent, CalendarCreateError> {
        self.check_personal_calendar(owner, generation, draft.calendar_uuid)
            .await?;
        self.check_invited_participants(owner, generation, draft)
            .await?;
        match self.post_personal_event(owner, generation, draft).await {
            Err(CalendarCreateError::UnknownOutcome(_)) => {
                if let Some(event) = self.confirm_event(owner, generation, draft).await? {
                    return Ok(event);
                }
                // Только подтверждённое отсутствие UUID разрешает ещё один POST.
                let repeated = self.post_personal_event(owner, generation, draft).await;
                self.confirm_repeated_create(owner, generation, draft, repeated)
                    .await
            }
            Err(CalendarCreateError::Conflict) => self
                .confirm_event(owner, generation, draft)
                .await?
                .ok_or(CalendarCreateError::Conflict),
            result => result,
        }
    }

    /// Возобновляет неопределённую попытку с прежним черновиком, начиная со сверки по UUID.
    pub async fn retry_create_event(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        draft: &CalendarEventDraft,
    ) -> Result<CalendarEvent, CalendarCreateError> {
        if let Some(event) = self.confirm_event(owner, generation, draft).await? {
            return Ok(event);
        }
        let repeated = match self
            .check_personal_calendar(owner, generation, draft.calendar_uuid)
            .await
        {
            Ok(()) => match self
                .check_invited_participants(owner, generation, draft)
                .await
            {
                Ok(()) => self.post_personal_event(owner, generation, draft).await,
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        self.confirm_repeated_create(owner, generation, draft, repeated)
            .await
    }

    /// Проверяет, что приглашённые доступны в текущем проекте.
    async fn check_invited_participants(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        draft: &CalendarEventDraft,
    ) -> Result<(), CalendarCreateError> {
        let Some(invited) = &draft.participant_uuids else {
            return Ok(());
        };
        let available = self.calendar_participants(owner, generation).await?;
        if invited.iter().any(|id| {
            !available.contains(id) || id.to_string().eq_ignore_ascii_case(&owner.user_id)
        }) {
            return Err(CalendarCreateError::Forbidden);
        }
        Ok(())
    }

    /// Сверяет прежнюю попытку, если повтор не подтвердил запись.
    async fn confirm_repeated_create(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        draft: &CalendarEventDraft,
        result: Result<CalendarEvent, CalendarCreateError>,
    ) -> Result<CalendarEvent, CalendarCreateError> {
        if result.is_ok() {
            return result;
        }
        // Даже после отказа в повторе первый POST может ещё завершаться на сервере.
        self.confirm_event(owner, generation, draft)
            .await?
            .ok_or(CalendarCreateError::UnknownOutcome(draft.id()))
    }

    /// Проверяет актуальные метаданные личного календаря перед записью.
    pub(super) async fn check_personal_calendar(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<(), CalendarCreateError> {
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Calendar, generation)
            .await?;
        let mut url = https_origin(&owner.server).ok_or(CalendarCreateError::InvalidResponse)?;
        url.set_path(&format!("{CALENDARS_PATH}{id}"));
        self.check_active(owner, generation)?;
        let response = self
            .client
            .get(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .send()
            .await;
        self.check_active(owner, generation)?;
        let response = response.map_err(map_transport)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(CalendarCreateError::Forbidden);
        }
        check_status(response.status())?;
        let body = response.bytes().await;
        self.check_active(owner, generation)?;
        let row: CalendarRow = serde_json::from_slice(&body.map_err(map_transport)?)
            .map_err(|_| CalendarCreateError::InvalidResponse)?;
        let calendar = row.into_calendar(owner)?;
        if calendar.id != id {
            return Err(CalendarCreateError::InvalidResponse);
        }
        if !calendar.is_personal_writable() {
            return Err(CalendarCreateError::Forbidden);
        }
        Ok(())
    }

    /// Отправляет один POST и отличает явный отказ от ответа, требующего сверки.
    async fn post_personal_event(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        draft: &CalendarEventDraft,
    ) -> Result<CalendarEvent, CalendarCreateError> {
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Calendar, generation)
            .await?;
        let mut url = https_origin(&owner.server).ok_or(CalendarCreateError::InvalidResponse)?;
        url.set_path(EVENTS_PATH);
        let request = self
            .client
            .post(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .json(draft);
        self.check_active(owner, generation)?;
        let response = request.send().await;
        self.check_create_attempt(owner, generation, draft.id())?;
        let unknown = || CalendarCreateError::UnknownOutcome(draft.id());
        let response = response.map_err(|_| unknown())?;
        match response.status() {
            StatusCode::CREATED => {
                let body = response.bytes().await;
                self.check_create_attempt(owner, generation, draft.id())?;
                let row: EventRow =
                    serde_json::from_slice(&body.map_err(|_| unknown())?).map_err(|_| unknown())?;
                let event = row.into_event(owner).map_err(|_| unknown())?;
                draft.confirm(event)
            }
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                Err(CalendarCreateError::Validation)
            }
            StatusCode::UNAUTHORIZED => Err(CalendarCreateError::Unauthorized),
            StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => Err(CalendarCreateError::Forbidden),
            StatusCode::CONFLICT => Err(CalendarCreateError::Conflict),
            _ => Err(unknown()),
        }
    }

    /// Сверяет существующую запись. Только RecordNotFound подтверждает отсутствие события.
    async fn confirm_event(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        draft: &CalendarEventDraft,
    ) -> Result<Option<CalendarEvent>, CalendarCreateError> {
        let result = self.read_event_at(owner, generation, draft.id()).await;
        self.check_create_attempt(owner, generation, draft.id())?;
        match result {
            Ok(Some(event)) => draft.confirm(event).map(Some),
            Ok(None) => Ok(None),
            Err(_) => Err(CalendarCreateError::UnknownOutcome(draft.id())),
        }
    }

    /// Отличает потерю доступа внутри попытки от выхода или замены поколения.
    fn check_create_attempt(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<(), CalendarCreateError> {
        if let Err(error) = self.check_active(owner, generation) {
            let same_session = self.auth.snapshot().iter().any(|session| {
                &session.context == owner
                    && session.generation == generation
                    && session.status != SessionStatus::SigningOut
            });
            return Err(if same_session {
                CalendarCreateError::UnknownOutcome(id)
            } else {
                error.into()
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod participant_tests {
    use super::*;

    /// Проверяет состав запроса и подтверждение приглашённых независимо от порядка.
    #[test]
    fn shared_draft_requires_matching_participants_and_permission() {
        let id = Uuid::from_u128(1);
        let calendar = Uuid::from_u128(2);
        let first = Uuid::from_u128(3);
        let second = Uuid::from_u128(4);
        let draft = || {
            CalendarEventDraft::new(
                id,
                calendar,
                "Встреча".into(),
                "2026-01-01T10:00:00Z".into(),
                "2026-01-01T11:00:00Z".into(),
            )
            .unwrap()
        };
        assert!(draft().with_participants(vec![first, first], true).is_err());
        assert!(draft().with_participants(vec![Uuid::nil()], true).is_err());
        let shared = draft()
            .with_participants(vec![first, second], true)
            .unwrap();
        let json = serde_json::to_value(&shared).unwrap();
        assert_eq!(json["participants_can_edit"], true);
        assert_eq!(json["participant_uuids"].as_array().unwrap().len(), 2);
        let mut event = CalendarEvent {
            id,
            calendar_id: calendar,
            owner_user_id: None,
            participant_ids: Some(vec![second, first]),
            participants_can_edit: Some(true),
            title: "Встреча".into(),
            starts_at: "2026-01-01T10:00:00Z".into(),
            ends_at: "2026-01-01T11:00:00Z".into(),
            description: None,
            location: None,
        };
        assert!(shared.confirm(event.clone()).is_ok());
        event.participants_can_edit = Some(false);
        assert_eq!(shared.confirm(event), Err(CalendarCreateError::Conflict));
    }
}
