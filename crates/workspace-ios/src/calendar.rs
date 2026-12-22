//! Передаёт iOS расписание и карточку события через общий CalendarClient.
//! Здесь типы Swift, область чтения и проверка ссылок на события.

use std::{collections::HashSet, sync::Arc};

use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, IamError},
    calendar::{
        CalendarClient, CalendarCreateError, CalendarError, CalendarEvent, CalendarEventDraft,
        CalendarEventUpdate, CalendarRange,
    },
    context::{OwnerContext, SessionGeneration},
};

/// Событие из расписания с непрозрачной ссылкой для открытия карточки.
#[derive(uniffi::Record)]
pub struct MobileCalendarRow {
    pub id: String,                         // UUID события.
    pub calendar_id: String,                // UUID календаря.
    pub writable: bool,                     // Разрешено редактировать личный календарь.
    pub title: String,                      // Название события.
    pub starts_at: String,                  // Начало в RFC3339 UTC.
    pub ends_at: String,                    // Конец в RFC3339 UTC.
    pub description: Option<String>,        // Текст описания, если задан.
    pub location: Option<String>,           // Место события, если задано.
    pub event: Arc<MobileCalendarEventRef>, // Ссылка для чтения этой карточки.
}

/// Актуальная карточка события, прочитанная по UUID.
#[derive(uniffi::Record)]
pub struct MobileCalendarEvent {
    pub id: String,                  // UUID события.
    pub calendar_id: String,         // UUID календаря.
    pub title: String,               // Название события.
    pub starts_at: String,           // Начало в RFC3339 UTC.
    pub ends_at: String,             // Конец в RFC3339 UTC.
    pub description: Option<String>, // Текст описания, если задан.
    pub location: Option<String>,    // Место события, если задано.
    pub participants: Vec<String>,   // Участники встречи.
    pub can_edit: bool,              // Разрешено редактирование участникам.
    pub organizer: bool,             // Текущий пользователь организатор.
}

/// Причина, по которой экран не смог прочитать календарь.
#[derive(Debug, PartialEq, Eq, uniffi::Error)]
pub enum MobileCalendarError {
    StaleSession,   // Профиль или нужное поколение входа закрыты.
    Denied,         // Сервис или IAM отклонил доступ.
    Unavailable,    // Сервис, сеть или ответ непригодны для чтения.
    InvalidRange,   // Переданы некорректные границы UTC.
    UnknownOutcome, // Запись могла завершиться, нужна сверка.
    Validation,     // Поля события некорректны.
    Conflict,       // Запись изменилась или UUID занят.
}

impl std::fmt::Display for MobileCalendarError {
    /// Даёт Swift короткое описание без содержимого ответа или учётных данных.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for MobileCalendarError {}

impl From<AuthError> for MobileCalendarError {
    /// Различает недоступную сессию, отказ в доступе и временный сбой.
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::SessionUnavailable
            | AuthError::ReauthenticationRequired
            | AuthError::Iam(IamError::ReauthenticationRequired) => Self::StaleSession,
            AuthError::Iam(IamError::InvalidCredentials) => Self::Denied,
            _ => Self::Unavailable,
        }
    }
}

impl From<CalendarError> for MobileCalendarError {
    /// Переносит классы ошибок чтения Core на границу Swift.
    fn from(error: CalendarError) -> Self {
        match error {
            CalendarError::Auth(error) => error.into(),
            CalendarError::Unauthorized | CalendarError::Forbidden => Self::Denied,
            _ => Self::Unavailable,
        }
    }
}

/// Привязывает запрос календаря к тому же экземпляру профиля и входу.
#[derive(Clone)]
pub(super) struct CalendarSession {
    pub(super) owner: OwnerContext, // Полный ключ аккаунта Workspace.
    pub(super) generation: SessionGeneration, // Поколение выбранного входа.
    pub(super) profile: Arc<()>,    // Привязка к экземпляру MobileAuth.
}

/// Непрозрачная ссылка на событие, полученное в текущем профиле.
#[derive(uniffi::Object)]
pub struct MobileCalendarEventRef {
    session: CalendarSession, // Область чтения расписания.
    id: Uuid,                 // UUID конкретного события.
    calendar_id: Uuid,        // Календарь, в котором событие вернулось.
}

impl MobileCalendarEventRef {
    /// Отклоняет ссылку от другого владельца, поколения или экземпляра профиля.
    pub(super) fn validate(&self, session: &CalendarSession) -> Result<(), MobileCalendarError> {
        if self.session.owner != session.owner
            || self.session.generation != session.generation
            || !Arc::ptr_eq(&self.session.profile, &session.profile)
        {
            return Err(MobileCalendarError::StaleSession);
        }
        Ok(())
    }
}

/// Загружает каталог и события, сохраняя исходные UTC времена для отображения в зоне iOS.
pub(super) async fn load_day(
    client: CalendarClient,
    session: CalendarSession,
    range: CalendarRange,
) -> Result<Vec<MobileCalendarRow>, MobileCalendarError> {
    let catalog = client
        .calendar_catalog(&session.owner, session.generation)
        .await?;
    let calendars: HashSet<_> = catalog.iter().map(|calendar| calendar.id).collect();
    let internal: HashSet<_> = catalog
        .iter()
        .filter(|calendar| calendar.external_account_id.is_none())
        .map(|calendar| calendar.id)
        .collect();
    let writable: HashSet<_> = catalog
        .iter()
        .filter(|calendar| calendar.is_personal_writable())
        .map(|calendar| calendar.id)
        .collect();
    let events = client
        .events_in_range(&session.owner, session.generation, range)
        .await?;

    // Ответ из неизвестного календаря нельзя считать подтверждённым пустым расписанием.
    let mut ids = HashSet::new();
    if events
        .iter()
        .any(|event| !calendars.contains(&event.calendar_id) || !ids.insert(event.id))
    {
        return Err(MobileCalendarError::Unavailable);
    }
    Ok(events
        .into_iter()
        .filter(|event| internal.contains(&event.calendar_id))
        .map(|event| MobileCalendarRow {
            id: event.id.to_string(),
            calendar_id: event.calendar_id.to_string(),
            writable: writable.contains(&event.calendar_id),
            title: event.title,
            starts_at: event.starts_at,
            ends_at: event.ends_at,
            description: event.description,
            location: event.location,
            event: Arc::new(MobileCalendarEventRef {
                session: session.clone(),
                id: event.id,
                calendar_id: event.calendar_id,
            }),
        })
        .collect())
}

/// Читает карточку только для ранее полученного события в том же календаре.
pub(super) async fn load_event(
    client: CalendarClient,
    event: Arc<MobileCalendarEventRef>,
) -> Result<Option<MobileCalendarEvent>, MobileCalendarError> {
    let Some(detail) = client
        .event(&event.session.owner, event.session.generation, event.id)
        .await?
    else {
        return Ok(None);
    };
    if detail.calendar_id != event.calendar_id {
        return Err(MobileCalendarError::Unavailable);
    }
    let organizer = detail.owner_user_id.is_some_and(|id| {
        id.to_string()
            .eq_ignore_ascii_case(&event.session.owner.user_id)
    });
    let mut result: MobileCalendarEvent = detail.into();
    result.organizer = organizer;
    Ok(Some(result))
}

impl From<CalendarEvent> for MobileCalendarEvent {
    /// Переносит поля карточки, включая дробные секунды и необязательные тексты.
    fn from(event: CalendarEvent) -> Self {
        Self {
            id: event.id.to_string(),
            calendar_id: event.calendar_id.to_string(),
            title: event.title,
            starts_at: event.starts_at,
            ends_at: event.ends_at,
            description: event.description,
            location: event.location,
            participants: event
                .participant_ids
                .unwrap_or_default()
                .into_iter()
                .map(|id| id.to_string())
                .collect(),
            can_edit: event.participants_can_edit.unwrap_or(false),
            organizer: false,
        }
    }
}

#[cfg(test)]
mod tests;

impl From<CalendarCreateError> for MobileCalendarError {
    /// Сохраняет различие между отказом и неподтверждённой записью.
    fn from(error: CalendarCreateError) -> Self {
        match error {
            CalendarCreateError::Auth(error) => error.into(),
            CalendarCreateError::Unauthorized | CalendarCreateError::Forbidden => Self::Denied,
            CalendarCreateError::Validation => Self::Validation,
            CalendarCreateError::Conflict => Self::Conflict,
            CalendarCreateError::UnknownOutcome(_) => Self::UnknownOutcome,
            _ => Self::Unavailable,
        }
    }
}

/// Возвращает календари, разрешённые для создания личного события.
#[derive(uniffi::Record)]
pub struct MobileWritableCalendar {
    pub id: String,    // UUID календаря.
    pub name: String,  // Название календаря.
    pub primary: bool, // Основной календарь владельца.
}

/// Загружает доступные для записи личные календари.
pub(super) async fn writable(
    client: CalendarClient,
    session: CalendarSession,
) -> Result<Vec<MobileWritableCalendar>, MobileCalendarError> {
    Ok(client
        .calendar_catalog(&session.owner, session.generation)
        .await?
        .into_iter()
        .filter(|calendar| calendar.is_personal_writable())
        .map(|calendar| MobileWritableCalendar {
            id: calendar.id.to_string(),
            name: calendar.name,
            primary: calendar.primary,
        })
        .collect())
}

/// Создаёт событие с тем же UUID при повторе после неизвестного результата.
pub(super) async fn create(
    client: CalendarClient,
    session: CalendarSession,
    id: String,
    calendar: String,
    title: String,
    start: String,
    end: String,
    retry: bool,
    participants: Vec<String>,
    can_edit: bool,
) -> Result<MobileCalendarEvent, MobileCalendarError> {
    let parse =
        |value: String| Uuid::parse_str(&value).map_err(|_| MobileCalendarError::Validation);
    let mut draft = CalendarEventDraft::new(parse(id)?, parse(calendar)?, title, start, end)?;
    if !participants.is_empty() {
        let ids = participants
            .into_iter()
            .map(parse)
            .collect::<Result<Vec<_>, _>>()?;
        draft = draft.with_participants(ids, can_edit)?;
    }
    let result = if retry {
        client
            .retry_create_event(&session.owner, session.generation, &draft)
            .await
    } else {
        client
            .create_event(&session.owner, session.generation, &draft)
            .await
    }?;
    Ok(result.into())
}

/// Перечитывает событие перед изменением и сохраняет дополнительные поля.
pub(super) async fn update(
    client: CalendarClient,
    event: Arc<MobileCalendarEventRef>,
    expected: MobileCalendarEvent,
    title: String,
    start: String,
    end: String,
    participants: Option<Vec<String>>,
    can_edit: bool,
) -> Result<MobileCalendarEvent, MobileCalendarError> {
    let session = &event.session;
    let current = client
        .event(&session.owner, session.generation, event.id)
        .await?
        .ok_or(MobileCalendarError::Conflict)?;
    if current.calendar_id != event.calendar_id
        || current.id.to_string() != expected.id
        || current.title != expected.title
        || current.starts_at != expected.starts_at
        || current.ends_at != expected.ends_at
        || current.description != expected.description
        || current.location != expected.location
        || current
            .participant_ids
            .as_ref()
            .map(|ids| {
                ids.iter()
                    .map(ToString::to_string)
                    .collect::<std::collections::BTreeSet<_>>()
            })
            .unwrap_or_default()
            != expected.participants.iter().cloned().collect()
        || current.participants_can_edit.unwrap_or(false) != expected.can_edit
    {
        return Err(MobileCalendarError::Conflict);
    }
    let mut update = CalendarEventUpdate::new(&current, title, start, end)?;
    if let Some(ids) = participants {
        let ids = ids
            .into_iter()
            .map(|id| Uuid::parse_str(&id).map_err(|_| MobileCalendarError::Validation))
            .collect::<Result<Vec<_>, _>>()?;
        update = update.with_participants(ids, can_edit)?;
    }
    Ok(client
        .update_event(&session.owner, session.generation, &current, &update)
        .await?
        .into())
}
