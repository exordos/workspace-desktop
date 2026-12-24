//! Передаёт Kotlin создание и редактирование разовых событий через CalendarClient.

use workspace_core::{
    calendar::{CalendarCreateError, CalendarError, CalendarEventDraft, CalendarEventUpdate},
    context::SessionGeneration,
};

use crate::{
    calendar::CalendarDayEntry,
    profile::WorkspaceProfile,
    sections::{SectionReadError, SectionWriteError, parse_resource},
    session::OwnerContext,
};

/// Личный календарь, в котором Core подтвердил возможность создавать события.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct WritableCalendarEntry {
    pub id: String,    // UUID личного календаря.
    pub title: String, // Название из каталога.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Возвращает записываемые личные календари выбранного входа.
    pub async fn load_writable_calendars(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<WritableCalendarEntry>, SectionWriteError> {
        let services = self.services()?;
        let calendars = services
            .calendar
            .calendars(&owner.into(), SessionGeneration(generation))
            .await?;
        self.services()?;
        Ok(calendars
            .into_iter()
            .filter(|calendar| calendar.is_personal_writable())
            .map(|calendar| WritableCalendarEntry {
                id: calendar.id.to_string(),
                title: calendar.name,
            })
            .collect())
    }

    /// Создаёт разовую встречу или сверяет предыдущую попытку с тем же UUID.
    #[expect(
        clippy::too_many_arguments,
        reason = "Поля формы доступны Kotlin отдельно"
    )]
    pub async fn create_calendar_event(
        &self,
        owner: OwnerContext,
        generation: u64,
        event_id: String,
        calendar_id: String,
        title: String,
        starts_at: String,
        ends_at: String,
        retry: bool,
    ) -> Result<CalendarDayEntry, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let draft = CalendarEventDraft::new(
            parse_resource(&event_id)?,
            parse_resource(&calendar_id)?,
            title,
            starts_at,
            ends_at,
        )?;
        let event = if retry {
            services
                .calendar
                .retry_create_event(&owner, generation, &draft)
                .await?
        } else {
            services
                .calendar
                .create_event(&owner, generation, &draft)
                .await?
        };
        self.services()?;
        Ok(event.into())
    }

    /// Проверяет прежний снимок и сохраняет название и время, сохраняя остальные поля.
    pub async fn update_calendar_event(
        &self,
        owner: OwnerContext,
        generation: u64,
        expected: CalendarDayEntry,
        title: String,
        starts_at: String,
        ends_at: String,
    ) -> Result<CalendarDayEntry, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let id = parse_resource(&expected.id)?;
        let current = services
            .calendar
            .event(&owner, generation, id)
            .await?
            .ok_or(SectionWriteError::NotFound)?;
        if CalendarDayEntry::from(current.clone()) != expected {
            return Err(SectionWriteError::Conflict);
        }
        let update = CalendarEventUpdate::new(&current, title, starts_at, ends_at)?;
        let edited = services
            .calendar
            .update_event(&owner, generation, &current, &update)
            .await?;
        self.services()?;
        Ok(edited.into())
    }
}

impl From<CalendarError> for SectionWriteError {
    /// Переносит ошибку предварительного чтения в категорию записи встречи.
    fn from(error: CalendarError) -> Self {
        SectionReadError::from(error).into()
    }
}

impl From<CalendarCreateError> for SectionWriteError {
    /// Сохраняет конфликт и неопределённый исход, требующий повторной сверки по UUID.
    fn from(error: CalendarCreateError) -> Self {
        match error {
            CalendarCreateError::Auth(error) => error.into(),
            CalendarCreateError::Unauthorized | CalendarCreateError::Forbidden => Self::Denied,
            CalendarCreateError::Validation => Self::InvalidInput,
            CalendarCreateError::Conflict => Self::Conflict,
            CalendarCreateError::UnknownOutcome(_) => Self::UnknownOutcome,
            CalendarCreateError::Unavailable | CalendarCreateError::InvalidResponse => {
                Self::Unavailable
            }
        }
    }
}
