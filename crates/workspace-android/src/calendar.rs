//! Передаёт Kotlin личную повестку и карточки событий из CalendarClient.

use workspace_core::{
    calendar::{CalendarError, CalendarEvent, CalendarRange},
    context::SessionGeneration,
};

use crate::{
    profile::WorkspaceProfile,
    sections::{SectionReadError, parse_resource},
    session::OwnerContext,
};

/// Строка повестки или карточка события по данным Core.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct CalendarDayEntry {
    pub id: String,                  // UUID события.
    pub calendar_id: String,         // UUID личного календаря.
    pub title: String,               // Название события.
    pub starts_at: String,           // Начало в RFC3339 UTC.
    pub ends_at: String,             // Конец в RFC3339 UTC.
    pub description: Option<String>, // Описание, если оно задано.
    pub location: Option<String>,    // Место, если оно задано.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Читает повестку для переданного полуоткрытого диапазона и поколения.
    pub async fn load_calendar_day(
        &self,
        owner: OwnerContext,
        generation: u64,
        from: String,
        to: String,
    ) -> Result<Vec<CalendarDayEntry>, SectionReadError> {
        let services = self.services()?;
        let range = CalendarRange::new(from, to)?;
        let events = services
            .calendar
            .day_events(&owner.into(), SessionGeneration(generation), range)
            .await?;
        self.services()?;
        Ok(events.into_iter().map(|item| item.event.into()).collect())
    }

    /// Повторно проверяет доступность события и его принадлежность исходному календарю.
    pub async fn load_calendar_event(
        &self,
        owner: OwnerContext,
        generation: u64,
        calendar_id: String,
        event_id: String,
    ) -> Result<Option<CalendarDayEntry>, SectionReadError> {
        let services = self.services()?;
        let calendar = parse_resource(&calendar_id)?;
        let event = parse_resource(&event_id)?;
        let item = services
            .calendar
            .event(&owner.into(), SessionGeneration(generation), event)
            .await?;
        self.services()?;
        if item
            .as_ref()
            .is_some_and(|item| item.calendar_id != calendar)
        {
            return Err(SectionReadError::NotFound);
        }
        Ok(item.map(Into::into))
    }
}

impl From<CalendarError> for SectionReadError {
    /// Переносит безопасные категории ошибки календаря на мобильную границу.
    fn from(error: CalendarError) -> Self {
        match error {
            CalendarError::Auth(error) => error.into(),
            CalendarError::Unauthorized | CalendarError::Forbidden => Self::Denied,
            CalendarError::Validation => Self::InvalidInput,
            _ => Self::Unavailable,
        }
    }
}

impl From<CalendarEvent> for CalendarDayEntry {
    /// Переносит исходные UTC времена, оставляя выбор локального формата Kotlin.
    fn from(event: CalendarEvent) -> Self {
        Self {
            id: event.id.to_string(),
            calendar_id: event.calendar_id.to_string(),
            title: event.title,
            starts_at: event.starts_at,
            ends_at: event.ends_at,
            description: event.description,
            location: event.location,
        }
    }
}
