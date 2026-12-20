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
        })
    }

    /// Проверяет, совпадает ли ответ с отправленным содержимым.
    fn matches(&self, event: &CalendarEvent) -> bool {
        event.title == self.title
            && utc_key(&event.starts_at) == utc_key(&self.starts_at)
            && utc_key(&event.ends_at) == utc_key(&self.ends_at)
            && event.description == self.description
            && event.location == self.location
    }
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
        if id.is_nil() || name.trim().is_empty() || name.chars().count() > 256 {
            return Err(CalendarCreateError::Validation);
        }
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
        let result = self
            .write_event(
                owner,
                generation,
                event.id,
                "",
                false,
                &serde_json::json!({"payload": update}),
            )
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
        if destination.is_nil() || event.id.is_nil() {
            return Err(CalendarCreateError::Validation);
        }
        self.check_personal_calendar(owner, generation, event.calendar_id)
            .await?;
        self.check_personal_calendar(owner, generation, destination)
            .await?;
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
