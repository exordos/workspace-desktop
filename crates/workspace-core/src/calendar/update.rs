//! Записывает внутренние календари и изменения событий по контракту Workspace.
//! Проверяет владельца, время и подтверждённые сервером поля перед выдачей результата.

use reqwest::{StatusCode, header::ACCEPT};
use serde::Serialize;
use uuid::Uuid;

use super::{
    CALENDARS_PATH, CalendarClient, CalendarCreateError, CalendarEvent, CalendarRow,
    CalendarSummary, EVENTS_PATH, EventRow, utc_key, valid_interval,
};
use crate::{
    auth::Service,
    context::{OwnerContext, SessionGeneration},
    workspace_direct::https_origin,
};

/// Проверенные поля полного содержимого события.
#[derive(Clone, Debug, Serialize)]
pub struct CalendarEventUpdate {
    kind: &'static str,          // Тип записи API.
    title: String,               // Название события.
    starts_at: String,           // Начало в UTC.
    ends_at: String,             // Конец в UTC.
    description: Option<String>, // Описание, сохраняемое при редактировании.
    location: Option<String>,    // Место, сохраняемое при редактировании.
    #[serde(skip_serializing_if = "Option::is_none")]
    participant_uuids: Option<Vec<Uuid>>, // Новый состав встречи.
    #[serde(skip_serializing_if = "Option::is_none")]
    participants_can_edit: Option<bool>, // Новое право участников.
}

impl CalendarEventUpdate {
    /// Проверяет новые поля и сохраняет описание и место исходной записи.
    pub fn new(
        event: &CalendarEvent,
        title: String,
        starts_at: String,
        ends_at: String,
    ) -> Result<Self, CalendarCreateError> {
        if event.id.is_nil()
            || event.calendar_id.is_nil()
            || title.is_empty()
            || title.chars().count() > 1024
            || !valid_interval(&starts_at, &ends_at)
        {
            return Err(CalendarCreateError::Validation);
        }
        Ok(Self {
            kind: "event",
            title,
            starts_at,
            ends_at,
            description: event.description.clone(),
            location: event.location.clone(),
            participant_uuids: None,
            participants_can_edit: None,
        })
    }

    /// Задаёт полный состав и право участников для изменения организатором.
    pub fn with_participants(
        mut self,
        ids: Vec<Uuid>,
        can_edit: bool,
    ) -> Result<Self, CalendarCreateError> {
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        if ids.iter().any(Uuid::is_nil) || unique.len() != ids.len() {
            return Err(CalendarCreateError::Validation);
        }
        self.participant_uuids = Some(ids);
        self.participants_can_edit = Some(can_edit);
        Ok(self)
    }

    /// Формирует тело PUT с составом на верхнем уровне.
    fn request_body(&self) -> Result<serde_json::Value, CalendarCreateError> {
        let mut payload =
            serde_json::to_value(self).map_err(|_| CalendarCreateError::Validation)?;
        let fields = payload
            .as_object_mut()
            .ok_or(CalendarCreateError::Validation)?;
        let participants = fields.remove("participant_uuids");
        let can_edit = fields.remove("participants_can_edit");
        let mut body = serde_json::json!({"payload": payload});
        if let Some(value) = participants {
            body["participant_uuids"] = value;
        }
        if let Some(value) = can_edit {
            body["participants_can_edit"] = value;
        }
        Ok(body)
    }

    /// Проверяет, совпадает ли ответ с отправленным содержимым.
    fn matches(&self, event: &CalendarEvent) -> bool {
        event.title == self.title
            && utc_key(&event.starts_at) == utc_key(&self.starts_at)
            && utc_key(&event.ends_at) == utc_key(&self.ends_at)
            && event.description == self.description
            && event.location == self.location
            && self.participant_uuids.as_ref().is_none_or(|ids| {
                event.participant_ids.as_ref().is_some_and(|actual| {
                    ids.iter().collect::<std::collections::HashSet<_>>() == actual.iter().collect()
                })
            })
            && self
                .participants_can_edit
                .is_none_or(|value| event.participants_can_edit == Some(value))
    }
}

/// Проверяет, что состав меняет организатор актуального события.
fn check_participant_update(
    current: &CalendarEvent,
    expected: &CalendarEvent,
    user: Uuid,
) -> Result<(), CalendarCreateError> {
    if current.owner_user_id != Some(user) || current != expected {
        return Err(CalendarCreateError::Conflict);
    }
    Ok(())
}

impl CalendarClient {
    /// Создаёт внутренний календарь с UUID, который можно сверить после обрыва.
    pub async fn create_calendar(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        name: &str,
    ) -> Result<CalendarSummary, CalendarCreateError> {
        check_calendar_name(id, name)?;
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Calendar, generation)
            .await?;
        let mut url = https_origin(&owner.server).ok_or(CalendarCreateError::InvalidResponse)?;
        url.set_path(CALENDARS_PATH);
        self.check_active(owner, generation)?;
        let response = self
            .client
            .post(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .json(&serde_json::json!({"uuid": id, "name": name}))
            .send()
            .await;
        self.check_active(owner, generation)
            .map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        let response = response.map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        if response.status() != StatusCode::CREATED {
            return Err(write_status(response.status(), id));
        }
        let body = response
            .bytes()
            .await
            .map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        self.check_active(owner, generation)
            .map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        let row: CalendarRow =
            serde_json::from_slice(&body).map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        let calendar = row
            .into_calendar(owner)
            .map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        if calendar.id != id || calendar.name != name || !calendar.is_personal_writable() {
            return Err(CalendarCreateError::UnknownOutcome(id));
        }
        Ok(calendar)
    }

    /// Ищет календарь с UUID исходной попытки, чтобы подтвердить создание без нового POST.
    pub async fn confirm_calendar_creation(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        name: &str,
    ) -> Result<Option<CalendarSummary>, CalendarCreateError> {
        check_calendar_name(id, name)?;
        let calendar = self
            .calendar_catalog(owner, generation)
            .await?
            .into_iter()
            .find(|calendar| calendar.id == id);
        if calendar
            .as_ref()
            .is_some_and(|calendar| calendar.name != name || !calendar.is_personal_writable())
        {
            return Err(CalendarCreateError::Conflict);
        }
        Ok(calendar)
    }

    /// Явно повторяет создание с исходным UUID и сверяет запись при позднем конфликте.
    pub async fn retry_create_calendar(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        name: &str,
    ) -> Result<CalendarSummary, CalendarCreateError> {
        if let Some(calendar) = self
            .confirm_calendar_creation(owner, generation, id, name)
            .await?
        {
            return Ok(calendar);
        }
        match self.create_calendar(owner, generation, id, name).await {
            Err(CalendarCreateError::Conflict | CalendarCreateError::UnknownOutcome(_)) => self
                .confirm_calendar_creation(owner, generation, id, name)
                .await?
                .ok_or(CalendarCreateError::UnknownOutcome(id)),
            result => result,
        }
    }

    /// Обновляет только payload события в доступном внутреннем календаре.
    pub async fn update_event(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        event: &CalendarEvent,
        update: &CalendarEventUpdate,
    ) -> Result<CalendarEvent, CalendarCreateError> {
        self.check_personal_calendar(owner, generation, event.calendar_id)
            .await?;
        if let Some(ids) = &update.participant_uuids {
            let current = self
                .event(owner, generation, event.id)
                .await?
                .ok_or(CalendarCreateError::Conflict)?;
            let user =
                Uuid::parse_str(&owner.user_id).map_err(|_| CalendarCreateError::Validation)?;
            check_participant_update(&current, event, user)?;
            let available = self.calendar_participants(owner, generation).await?;
            if ids.iter().any(|id| *id == user || !available.contains(id)) {
                return Err(CalendarCreateError::Validation);
            }
        }
        let body = update.request_body()?;
        let result = self
            .write_event(owner, generation, event.id, "", false, &body)
            .await;
        let result = result?;
        if result.id != event.id
            || result.calendar_id != event.calendar_id
            || !update.matches(&result)
        {
            return Err(CalendarCreateError::UnknownOutcome(event.id));
        }
        Ok(result)
    }

    /// Переносит событие между двумя доступными внутренними календарями.
    pub async fn move_event(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        event: &CalendarEvent,
        destination: Uuid,
    ) -> Result<CalendarEvent, CalendarCreateError> {
        if destination.is_nil() || event.id.is_nil() || destination == event.calendar_id {
            return Err(CalendarCreateError::Validation);
        }
        self.check_personal_calendar(owner, generation, event.calendar_id)
            .await?;
        self.check_personal_calendar(owner, generation, destination)
            .await?;
        let current = self.read_event_at(owner, generation, event.id).await?;
        if !current.is_some_and(|current| same_move_snapshot(current, event.clone())) {
            return Err(CalendarCreateError::Conflict);
        }
        let result = self
            .write_event(
                owner,
                generation,
                event.id,
                "/actions/move/invoke",
                true,
                &serde_json::json!({"calendar_uuid": destination}),
            )
            .await?;
        if result.id != event.id || result.calendar_id != destination {
            return Err(CalendarCreateError::UnknownOutcome(event.id));
        }
        Ok(result)
    }

    /// Перечитывает право обоих календарей и определяет, где находится исходное событие.
    pub async fn confirm_event_move(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        event: &CalendarEvent,
        destination: Uuid,
    ) -> Result<Option<CalendarEvent>, CalendarCreateError> {
        if destination.is_nil() || event.id.is_nil() || destination == event.calendar_id {
            return Err(CalendarCreateError::Validation);
        }
        self.check_personal_calendar(owner, generation, event.calendar_id)
            .await?;
        self.check_personal_calendar(owner, generation, destination)
            .await?;
        let Some(current) = self.read_event_at(owner, generation, event.id).await? else {
            return Ok(None);
        };
        let mut expected = event.clone();
        if current.calendar_id == destination {
            expected.calendar_id = destination;
        }
        if !same_move_snapshot(current.clone(), expected) {
            return Err(CalendarCreateError::Conflict);
        }
        Ok(Some(current))
    }

    /// Отправляет изменение один раз. Не повторяет запрос при неизвестном результате.
    async fn write_event(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        suffix: &str,
        post: bool,
        body: &serde_json::Value,
    ) -> Result<CalendarEvent, CalendarCreateError> {
        if id.is_nil() {
            return Err(CalendarCreateError::Validation);
        }
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Calendar, generation)
            .await?;
        let mut url = https_origin(&owner.server).ok_or(CalendarCreateError::InvalidResponse)?;
        url.set_path(&format!("{EVENTS_PATH}{id}{suffix}"));
        let request = if post {
            self.client.post(url)
        } else {
            self.client.put(url)
        };
        self.check_active(owner, generation)?;
        let response = request
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .json(body)
            .send()
            .await;
        self.check_active(owner, generation)
            .map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        let response = response.map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        if response.status() != StatusCode::OK {
            return Err(write_status(response.status(), id));
        }
        let body = response
            .bytes()
            .await
            .map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        self.check_active(owner, generation)
            .map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        let row: EventRow =
            serde_json::from_slice(&body).map_err(|_| CalendarCreateError::UnknownOutcome(id))?;
        row.into_event(owner)
            .map_err(|_| CalendarCreateError::UnknownOutcome(id))
    }
}

/// Проверяет UUID операции и название личного календаря до обращения к серверу.
fn check_calendar_name(id: Uuid, name: &str) -> Result<(), CalendarCreateError> {
    if id.is_nil() || name.trim().is_empty() || name.chars().count() > 256 {
        return Err(CalendarCreateError::Validation);
    }
    Ok(())
}

/// Сверяет все поля встречи, считая перестановку участников тем же составом.
fn same_move_snapshot(mut current: CalendarEvent, mut expected: CalendarEvent) -> bool {
    for event in [&mut current, &mut expected] {
        if let Some(ids) = event.participant_ids.as_mut() {
            ids.sort_unstable();
        }
    }
    current == expected
}

/// Переводит явный отказ записи и неизвестный результат в ошибки формы.
fn write_status(status: StatusCode, id: Uuid) -> CalendarCreateError {
    match status {
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
            CalendarCreateError::Validation
        }
        StatusCode::UNAUTHORIZED => CalendarCreateError::Unauthorized,
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => CalendarCreateError::Forbidden,
        StatusCode::CONFLICT => CalendarCreateError::Conflict,
        _ => CalendarCreateError::UnknownOutcome(id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет сохранение описания и места при изменении заголовка.
    #[test]
    fn update_preserves_fields_and_rejects_invalid_interval() {
        let event = CalendarEvent {
            id: Uuid::from_u128(1),
            calendar_id: Uuid::from_u128(2),
            owner_user_id: None,
            participant_ids: None,
            participants_can_edit: None,
            title: "До".into(),
            starts_at: "2026-01-01T10:00:00Z".into(),
            ends_at: "2026-01-01T11:00:00Z".into(),
            description: Some("Описание".into()),
            location: Some("Место".into()),
        };
        let update = CalendarEventUpdate::new(
            &event,
            "После".into(),
            event.starts_at.clone(),
            event.ends_at.clone(),
        )
        .unwrap();
        let body = serde_json::to_value(update).unwrap();
        assert_eq!(body["description"], "Описание");
        assert_eq!(body["location"], "Место");
        assert!(
            CalendarEventUpdate::new(
                &event,
                "После".into(),
                event.ends_at.clone(),
                event.starts_at.clone()
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod participant_update_tests {
    use super::*;

    /// Отличает старую карточку от полного пустого списка участников организатора.
    #[test]
    fn replacing_roster_requires_complete_metadata_and_organizer() {
        use crate::calendar::can_replace_participants;

        assert!(!can_replace_participants(None, false, None, "owner"));
        assert!(!can_replace_participants(
            Some("owner"),
            false,
            Some(false),
            "owner"
        ));
        assert!(!can_replace_participants(
            Some("owner"),
            true,
            None,
            "owner"
        ));
        assert!(!can_replace_participants(
            Some("owner"),
            true,
            Some(false),
            "guest"
        ));
        assert!(can_replace_participants(
            Some("OWNER"),
            true,
            Some(false),
            "owner"
        ));
    }

    /// Отклоняет чужое событие и устаревший снимок организатора.
    #[test]
    fn rejects_other_owner_and_stale_event() {
        let user = Uuid::from_u128(1);
        let event = CalendarEvent {
            id: Uuid::from_u128(2),
            calendar_id: Uuid::from_u128(3),
            owner_user_id: Some(user),
            participant_ids: None,
            participants_can_edit: None,
            title: "Meeting".into(),
            starts_at: "2026-12-22T10:00:00Z".into(),
            ends_at: "2026-12-22T11:00:00Z".into(),
            description: None,
            location: None,
        };
        assert!(check_participant_update(&event, &event, user).is_ok());
        assert!(check_participant_update(&event, &event, Uuid::from_u128(4)).is_err());
        let mut changed = event.clone();
        changed.title = "Changed".into();
        assert!(check_participant_update(&changed, &event, user).is_err());
    }

    /// Проверяет явную очистку состава и отключение права в JSON.
    #[test]
    fn serializes_empty_participants_and_false() {
        let update = CalendarEventUpdate {
            kind: "event",
            title: "Meeting".into(),
            starts_at: "2026-12-22T10:00:00Z".into(),
            ends_at: "2026-12-22T11:00:00Z".into(),
            description: None,
            location: None,
            participant_uuids: None,
            participants_can_edit: None,
        }
        .with_participants(Vec::new(), false)
        .unwrap();
        let json = update.request_body().unwrap();
        assert!(json["payload"].get("participant_uuids").is_none());
        assert!(json["payload"].get("participants_can_edit").is_none());
        assert_eq!(json["participant_uuids"], serde_json::json!([]));
        assert_eq!(json["participants_can_edit"], false);
    }
}
