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

/// Полный набор участников, который можно отправить при правке состава.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct CalendarParticipantChange {
    pub ids: Vec<String>, // Подтверждённые UUID участников, пустой список очищает состав.
    pub can_edit: bool,   // Разрешение участникам редактировать встречу.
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
        participants: Option<CalendarParticipantChange>,
    ) -> Result<CalendarDayEntry, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let mut draft = CalendarEventDraft::new(
            parse_resource(&event_id)?,
            parse_resource(&calendar_id)?,
            title,
            starts_at,
            ends_at,
        )?;
        if let Some(change) = participants {
            draft = draft.with_participants(parse_participants(&change)?, change.can_edit)?;
        }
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

    /// Проверяет снимок и сохраняет время, название и изменённый организатором состав.
    pub async fn update_calendar_event(
        &self,
        owner: OwnerContext,
        generation: u64,
        expected: CalendarDayEntry,
        title: String,
        starts_at: String,
        ends_at: String,
        participants: Option<CalendarParticipantChange>,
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
        let mut update = CalendarEventUpdate::new(&current, title, starts_at, ends_at)?;
        if let Some(change) = participants {
            // Состав заменяется целиком. Для него нужны все исходные поля и право организатора.
            if !current.can_replace_participants(&owner.user_id) {
                return Err(SectionWriteError::Denied);
            }
            update = update.with_participants(parse_participants(&change)?, change.can_edit)?;
        }
        // Для обычной правки Core проверяет доступность записи календаря, а PUT проверяет право на событие.
        let edited = services
            .calendar
            .update_event(&owner, generation, &current, &update)
            .await?;
        self.services()?;
        Ok(edited.into())
    }
}

/// Переводит UUID формы в значения, проверяемые CalendarClient.
fn parse_participants(
    change: &CalendarParticipantChange,
) -> Result<Vec<uuid::Uuid>, SectionWriteError> {
    change
        .ids
        .iter()
        .map(|id| parse_resource(id).map_err(Into::into))
        .collect()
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
