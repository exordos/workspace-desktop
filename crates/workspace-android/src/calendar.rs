//! Передаёт Kotlin личную повестку и карточки событий из CalendarClient.

use std::collections::HashMap;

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
    pub id: String,                           // UUID события.
    pub calendar_id: String,                  // UUID личного календаря.
    pub title: String,                        // Название события.
    pub starts_at: String,                    // Начало в RFC3339 UTC.
    pub ends_at: String,                      // Конец в RFC3339 UTC.
    pub description: Option<String>,          // Описание, если оно задано.
    pub location: Option<String>,             // Место, если оно задано.
    pub organizer_id: Option<String>,         // UUID организатора, если его сообщил сервер.
    pub participant_ids: Option<Vec<String>>, // Исходный состав, если он доступен.
    pub participants_can_edit: Option<bool>,  // Исходное право участников.
}

/// Проверяет, что исходный снимок позволяет предложить организатору замену состава.
#[uniffi::export]
pub fn calendar_can_replace_participants(entry: CalendarDayEntry, user_id: String) -> bool {
    workspace_core::calendar::can_replace_participants(
        entry.organizer_id.as_deref(),
        entry.participant_ids.is_some(),
        entry.participants_can_edit,
        &user_id,
    )
}

/// Участник, которого Calendar разрешает пригласить в текущем проекте.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct CalendarParticipantEntry {
    pub id: String,   // UUID доступного участника.
    pub name: String, // Имя из справочника или UUID, когда имени нет.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Читает разрешённый состав и дополняет UUID именами из общего справочника.
    pub async fn load_calendar_participants(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<CalendarParticipantEntry>, SectionReadError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let ids = services
            .calendar
            .calendar_participants(&owner, generation)
            .await?;
        let names: HashMap<_, _> = services
            .source
            .direct_chat_peers(&services.sync, &owner, generation)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(id, user)| (id, user.display_name))
            .collect();
        self.services()?;
        services
            .auth
            .with_confirmed_generation(&owner, generation, || {
                ids.into_iter()
                    .filter(|id| !owner.user_id.eq_ignore_ascii_case(&id.to_string()))
                    .map(|id| CalendarParticipantEntry {
                        id: id.to_string(),
                        name: names
                            .get(&id)
                            .filter(|name| !name.trim().is_empty())
                            .cloned()
                            .unwrap_or_else(|| id.to_string()),
                    })
                    .collect()
            })
            .map_err(Into::into)
    }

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
        let participant_ids = event.participant_ids.map(|ids| {
            let mut ids: Vec<_> = ids.into_iter().map(|id| id.to_string()).collect();
            ids.sort_unstable();
            ids
        });
        Self {
            id: event.id.to_string(),
            calendar_id: event.calendar_id.to_string(),
            title: event.title,
            starts_at: event.starts_at,
            ends_at: event.ends_at,
            description: event.description,
            location: event.location,
            organizer_id: event.owner_user_id.map(|id| id.to_string()),
            participant_ids,
            participants_can_edit: event.participants_can_edit,
        }
    }
}
