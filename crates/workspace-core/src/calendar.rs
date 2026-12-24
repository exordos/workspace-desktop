//! Читает внутренние календари и события и создаёт личные события.
//! Здесь описаны модели чтения, UTC окна и проверки поколения сессии.

use std::collections::HashSet;

use chrono::DateTime;
use reqwest::{Certificate, Client, StatusCode, header::ACCEPT};
use serde::Deserialize;
use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{Auth, AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    workspace_direct::{WorkspaceRoute, https_origin},
};

mod agenda;
mod create;
mod update;

pub use agenda::CalendarDayEvent;
pub use create::{CalendarCreateError, CalendarEventDraft};
pub use update::CalendarEventUpdate;

const CALENDARS_PATH: &str = "/api/workspace/v1/calendar/calendars/";
const EVENTS_PATH: &str = "/api/workspace/v1/calendar/events/";
const PAGE_LIMIT: u32 = 100;
const PAGINATION_MARKER: &str = "X-Pagination-Marker";

/// Представляет календарь, который доступен текущему аккаунту.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalendarSummary {
    pub id: Uuid,                          // UUID календаря Workspace.
    pub name: String,                      // Название календаря.
    pub primary: bool,                     // Основной календарь аккаунта.
    pub read_only: bool,                   // Сервер запрещает менять события календаря.
    pub external_account_id: Option<Uuid>, // Подключение CalDAV, если календарь импортирован.
}

impl CalendarSummary {
    /// Проверяет, что личный календарь доступен для записи.
    pub fn is_personal_writable(&self) -> bool {
        !self.read_only && self.external_account_id.is_none()
    }
}

/// Описывает событие календаря с UTC временами из Workspace API.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalendarEvent {
    pub id: Uuid,                            // UUID события Workspace.
    pub calendar_id: Uuid,                   // UUID календаря, в котором лежит событие.
    pub owner_user_id: Option<Uuid>,         // Организатор, если сервер передал его.
    pub participant_ids: Option<Vec<Uuid>>,  // Приглашённые участники.
    pub participants_can_edit: Option<bool>, // Разрешение участникам менять встречу.
    pub title: String,                       // Заголовок события.
    pub starts_at: String,                   // Начало в RFC3339 UTC с точностью до микросекунд.
    pub ends_at: String,                     // Конец в RFC3339 UTC с точностью до микросекунд.
    pub description: Option<String>,         // Описание, если оно задано.
    pub location: Option<String>,            // Место встречи, если оно задано.
}

impl CalendarEvent {
    /// Проверяет, что организатору доступен полный исходный снимок состава.
    pub fn can_replace_participants(&self, user_id: &str) -> bool {
        can_replace_participants(
            self.owner_user_id.map(|id| id.to_string()).as_deref(),
            self.participant_ids.is_some(),
            self.participants_can_edit,
            user_id,
        )
    }
}

/// Разрешает заменить состав только организатору, который видел список и право участников.
pub fn can_replace_participants(
    organizer_id: Option<&str>,
    roster_known: bool,
    participants_can_edit: Option<bool>,
    user_id: &str,
) -> bool {
    organizer_id.is_some_and(|id| id.eq_ignore_ascii_case(user_id))
        && roster_known
        && participants_can_edit.is_some()
}

/// Задаёт непустое окно событий с включённым началом и исключённым концом.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalendarRange {
    pub from: String, // Начало окна в RFC3339 UTC.
    pub to: String,   // Исключённый конец окна в RFC3339 UTC.
}

impl CalendarRange {
    /// Проверяет и создаёт half-open UTC окно для загрузки событий.
    pub fn new(from: impl Into<String>, to: impl Into<String>) -> Result<Self, CalendarError> {
        let value = Self {
            from: from.into(),
            to: to.into(),
        };
        if !valid_interval(&value.from, &value.to) {
            return Err(CalendarError::Validation);
        }
        Ok(value)
    }
}

/// Ошибки чтения календаря, пригодные для обработки вызывающим экраном.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum CalendarError {
    #[error(transparent)]
    Auth(#[from] AuthError), // IAM не выдал токен или поколение уже не активно.
    #[error("the calendar API did not accept the session token")]
    Unauthorized, // Сервер не принял токен текущей сессии.
    #[error("access to the calendar API resource is denied")]
    Forbidden, // Сервер запретил читать календарь.
    #[error("the calendar API is temporarily unavailable")]
    Temporary, // Сетевой сбой или временный серверный ответ.
    #[error("unexpected response from the calendar API")]
    InvalidResponse, // Ответ имеет неверный формат или нарушает контракт API.
    #[error("the calendar query did not pass validation")]
    Validation, // UUID или временной интервал запроса некорректен.
    #[error("the calendar HTTPS client could not be configured")]
    TransportSetup, // Не удалось создать HTTPS-клиент.
}

/// Читает календарные данные с токеном IAM для конкретного поколения входа.
#[derive(Clone)]
pub struct CalendarClient {
    auth: Auth,     // Проверяет владельца и выдаёт токен текущего входа.
    client: Client, // Повторно использует HTTPS соединения без редиректов.
}

impl CalendarClient {
    /// Читает доступных для приглашения участников текущего проекта.
    pub async fn calendar_participants(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Vec<Uuid>, CalendarError> {
        #[derive(Deserialize)]
        struct ParticipantRow {
            uuid: Uuid, // UUID доступного участника.
        }
        let participants = self
            .read_pages(
                owner,
                generation,
                "/api/workspace/v1/calendar/participants/",
                Vec::new(),
                |row: ParticipantRow| {
                    if row.uuid.is_nil() {
                        return Err(CalendarError::InvalidResponse);
                    }
                    Ok(row.uuid)
                },
            )
            .await?;
        let unique: HashSet<_> = participants.iter().collect();
        if unique.len() != participants.len() {
            return Err(CalendarError::InvalidResponse);
        }
        Ok(participants)
    }
    /// Создаёт клиент для системного сетевого маршрута Workspace.
    pub fn new(auth: Auth) -> Result<Self, CalendarError> {
        Self::with_route(auth, &WorkspaceRoute::default())
    }

    /// Создаёт клиент с сетевым маршрутом текущего профиля Workspace.
    pub fn with_route(auth: Auth, route: &WorkspaceRoute) -> Result<Self, CalendarError> {
        Self::build(auth, route, None)
    }

    /// Создаёт клиент для тестового сервера с одним доверенным DER-сертификатом.
    pub fn with_private_ca(auth: Auth, private_ca: &[u8]) -> Result<Self, CalendarError> {
        let certificate =
            Certificate::from_der(private_ca).map_err(|_| CalendarError::TransportSetup)?;
        Self::build(auth, &WorkspaceRoute::default(), Some(certificate))
    }

    /// Собирает HTTPS клиент с общей политикой маршрута Workspace.
    fn build(
        auth: Auth,
        route: &WorkspaceRoute,
        certificate: Option<Certificate>,
    ) -> Result<Self, CalendarError> {
        let client = route
            .https(certificate)
            .map_err(|_| CalendarError::TransportSetup)?
            .build()
            .map_err(|_| CalendarError::TransportSetup)?;
        Ok(Self { auth, client })
    }

    /// Возвращает все календари владельца, объединяя страницы API.
    pub async fn calendars(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Vec<CalendarSummary>, CalendarError> {
        self.calendar_catalog(owner, generation).await.map(|items| {
            items
                .into_iter()
                .filter(|item| item.external_account_id.is_none())
                .collect()
        })
    }

    /// Читает каталог целиком, чтобы отличить старые внешние календари от неизвестных UUID.
    pub async fn calendar_catalog(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Vec<CalendarSummary>, CalendarError> {
        self.read_pages(
            owner,
            generation,
            CALENDARS_PATH,
            Vec::new(),
            |row: CalendarRow| row.into_calendar(owner),
        )
        .await
    }

    /// Возвращает события, которые пересекают half-open UTC окно.
    pub async fn events_in_range(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        range: CalendarRange,
    ) -> Result<Vec<CalendarEvent>, CalendarError> {
        if !valid_interval(&range.from, &range.to) {
            return Err(CalendarError::Validation);
        }
        let query = vec![
            ("ends_after", range.from.clone()),
            ("starts_before", range.to.clone()),
        ];
        self.read_pages(owner, generation, EVENTS_PATH, query, |row: EventRow| {
            row.into_event(owner)
        })
        .await
        .map(|events| {
            events
                .into_iter()
                .filter(|event| overlaps(event, &range))
                .collect()
        })
    }

    /// Возвращает событие или None только при ответе `RecordNotFound`.
    pub async fn event(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<Option<CalendarEvent>, CalendarError> {
        let event = self.read_event_at(owner, generation, id).await?;
        if event.as_ref().is_some_and(|event| event.id != id) {
            return Err(CalendarError::InvalidResponse);
        }
        if let Some(item) = &event {
            let calendars = self.calendar_catalog(owner, generation).await?;
            let calendar = calendars
                .iter()
                .find(|calendar| calendar.id == item.calendar_id)
                .ok_or(CalendarError::InvalidResponse)?;
            if calendar.external_account_id.is_some() {
                return Ok(None);
            }
        }
        Ok(event)
    }

    /// Читает запись по адресу UUID. Сверку её полей выполняет вызывающая операция.
    async fn read_event_at(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<Option<CalendarEvent>, CalendarError> {
        if id.is_nil() {
            return Err(CalendarError::Validation);
        }
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Calendar, generation)
            .await?;
        let mut url = https_origin(&owner.server).ok_or(CalendarError::InvalidResponse)?;
        url.set_path(&format!("{EVENTS_PATH}{id}"));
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
            let body = response.bytes().await;
            self.check_active(owner, generation)?;
            let error: ApiError = serde_json::from_slice(&body.map_err(map_transport)?)
                .map_err(|_| CalendarError::InvalidResponse)?;
            return if error.kind == "RecordNotFound" {
                Ok(None)
            } else {
                Err(CalendarError::InvalidResponse)
            };
        }
        check_status(response.status())?;
        let body = response.bytes().await;
        self.check_active(owner, generation)?;
        let row: EventRow = serde_json::from_slice(&body.map_err(map_transport)?)
            .map_err(|_| CalendarError::InvalidResponse)?;
        let event = row.into_event(owner)?;
        self.check_active(owner, generation)?;
        Ok(Some(event))
    }

    /// Читает страницы, проверяя активность сессии между каждым сетевым шагом.
    async fn read_pages<T, R>(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        path: &str,
        mut query: Vec<(&'static str, String)>,
        convert: impl Fn(T) -> Result<R, CalendarError>,
    ) -> Result<Vec<R>, CalendarError>
    where
        T: for<'de> Deserialize<'de>,
    {
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Calendar, generation)
            .await?;
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        let mut marker: Option<String> = None;
        loop {
            self.check_active(owner, generation)?;
            query.retain(|(key, _)| *key != "page_limit" && *key != "page_marker");
            query.push(("page_limit", PAGE_LIMIT.to_string()));
            if let Some(value) = &marker {
                query.push(("page_marker", value.clone()));
            }
            let mut url = https_origin(&owner.server).ok_or(CalendarError::InvalidResponse)?;
            url.set_path(path);
            let response = self
                .client
                .get(url)
                .header(ACCEPT, "application/json")
                .bearer_auth(&token)
                .query(&query)
                .send()
                .await;
            self.check_active(owner, generation)?;
            let response = response.map_err(map_transport)?;
            check_status(response.status())?;
            let markers = response.headers().get_all(PAGINATION_MARKER);
            let mut values = markers.iter();
            let next = match values.next() {
                None => None,
                Some(value) => Some(
                    value
                        .to_str()
                        .map_err(|_| CalendarError::InvalidResponse)?
                        .to_owned(),
                ),
            };
            if values.next().is_some() {
                return Err(CalendarError::InvalidResponse);
            }
            let body = response.bytes().await;
            self.check_active(owner, generation)?;
            let rows: Vec<T> = serde_json::from_slice(&body.map_err(map_transport)?)
                .map_err(|_| CalendarError::InvalidResponse)?;
            for row in rows {
                result.push(convert(row)?);
            }
            match next {
                None => return Ok(result),
                Some(value) if value.is_empty() || !seen.insert(value.clone()) => {
                    return Err(CalendarError::InvalidResponse);
                }
                Some(value) => marker = Some(value),
            }
        }
    }

    /// Не позволяет позднему ответу старого входа попасть в состояние нового аккаунта.
    fn check_active(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), CalendarError> {
        self.auth.with_active_generation(owner, generation, || ())?;
        Ok(())
    }
}

#[derive(Deserialize)]
struct CalendarRow {
    uuid: Uuid,      // Идентификатор календаря на сервере.
    name: String,    // Название, которое вернул Workspace API.
    primary: bool,   // Основной календарь аккаунта.
    read_only: bool, // Серверный запрет на изменение событий.
    #[serde(default)]
    external_account_uuid: Option<Uuid>, // Связь с CalDAV, если календарь импортирован.
    #[serde(default)]
    project_id: Option<String>, // Проект-владелец, если поле присутствует в ответе.
}

impl CalendarRow {
    /// Проверяет поля календаря перед выдачей модели экрану.
    fn into_calendar(self, owner: &OwnerContext) -> Result<CalendarSummary, CalendarError> {
        if self.uuid.is_nil()
            || self.name.is_empty()
            || self.name.chars().count() > 256
            || self.external_account_uuid.is_some_and(|id| id.is_nil())
            || self
                .project_id
                .as_ref()
                .is_some_and(|project| !project.eq_ignore_ascii_case(&owner.project_id))
        {
            return Err(CalendarError::InvalidResponse);
        }
        Ok(CalendarSummary {
            id: self.uuid,
            name: self.name,
            primary: self.primary,
            read_only: self.read_only,
            external_account_id: self.external_account_uuid,
        })
    }
}

#[derive(Deserialize)]
struct EventRow {
    uuid: Uuid,          // Идентификатор события на сервере.
    calendar_uuid: Uuid, // Календарь, в котором хранится событие.
    #[serde(default)]
    owner_user_uuid: Option<Uuid>, // Организатор встречи.
    #[serde(default)]
    participant_uuids: Option<Vec<Uuid>>, // Приглашённые участники.
    #[serde(default)]
    participants_can_edit: Option<bool>, // Право участника на изменение.
    payload: EventPayload, // Поля встречи, показанные экраном.
    #[serde(default)]
    project_id: Option<String>, // Проект-владелец, если поле присутствует в ответе.
}

#[derive(Deserialize)]
struct EventPayload {
    kind: String,      // API-дискриминатор типа календарной записи.
    title: String,     // Заголовок события.
    starts_at: String, // Начало в RFC3339 UTC.
    ends_at: String,   // Конец в RFC3339 UTC.
    #[serde(default)]
    description: Option<String>, // Описание, если оно задано.
    #[serde(default)]
    location: Option<String>, // Место события, если оно задано.
}

impl EventRow {
    /// Проверяет событие и переносит его в тип, который использует экран.
    fn into_event(self, owner: &OwnerContext) -> Result<CalendarEvent, CalendarError> {
        let payload = self.payload;
        if self.uuid.is_nil()
            || self.calendar_uuid.is_nil()
            || self.owner_user_uuid.is_some_and(|id| id.is_nil())
            || self.participant_uuids.as_ref().is_some_and(|ids| {
                let unique: HashSet<_> = ids.iter().collect();
                ids.iter().any(Uuid::is_nil) || unique.len() != ids.len()
            })
            || payload.kind != "event"
            || payload.title.is_empty()
            || payload.title.chars().count() > 1024
            || payload
                .location
                .as_ref()
                .is_some_and(|text| text.chars().count() > 2048)
            || self
                .project_id
                .as_ref()
                .is_some_and(|project| !project.eq_ignore_ascii_case(&owner.project_id))
            || !valid_interval(&payload.starts_at, &payload.ends_at)
        {
            return Err(CalendarError::InvalidResponse);
        }
        Ok(CalendarEvent {
            id: self.uuid,
            calendar_id: self.calendar_uuid,
            owner_user_id: self.owner_user_uuid,
            participant_ids: self.participant_uuids,
            participants_can_edit: self.participants_can_edit,
            title: payload.title,
            starts_at: payload.starts_at,
            ends_at: payload.ends_at,
            description: payload.description,
            location: payload.location,
        })
    }
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(rename = "type")]
    kind: String, // Код ошибки Workspace, например RecordNotFound.
}

/// Проверяет валидную UTC дату и точный порядок RFC3339 значений до микросекунд.
fn valid_interval(from: &str, to: &str) -> bool {
    match (utc_key(from), utc_key(to)) {
        (Some(first), Some(last)) => first < last,
        _ => false,
    }
}

/// Приводит UTC timestamp к лексикографически сравнимой форме микросекунд.
fn utc_key(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    let head = value.get(..19)?;
    if bytes.len() < 20
        || head.bytes().enumerate().any(|(index, byte)| !match index {
            4 | 7 => byte == b'-',
            10 => byte == b'T',
            13 | 16 => byte == b':',
            _ => byte.is_ascii_digit(),
        })
        || !value.ends_with('Z')
    {
        return None;
    }
    if bytes.get(19) == Some(&b'.') {
        let fraction = value.get(20..value.len() - 1)?;
        if !(1..=6).contains(&fraction.len()) || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
    } else if bytes.get(19) == Some(&b'Z') && value.len() == 20 {
    } else {
        return None;
    };
    if head.get(..4)? == "0000" {
        return None;
    }
    let seconds = head[17..19].parse::<u8>().ok()?;
    if seconds > 59 {
        return None;
    }
    let parsed = DateTime::parse_from_rfc3339(value).ok()?;
    Some(parsed.timestamp_micros())
}

/// Проверяет пересечение события с окном без включения конечной границы.
fn overlaps(event: &CalendarEvent, range: &CalendarRange) -> bool {
    utc_key(&event.starts_at)
        .zip(utc_key(&range.to))
        .is_some_and(|(start, end)| start < end)
        && utc_key(&event.ends_at)
            .zip(utc_key(&range.from))
            .is_some_and(|(end, start)| end > start)
}

/// Переводит временный сбой транспорта в ошибку без деталей, которые могут содержать секреты.
fn map_transport(error: reqwest::Error) -> CalendarError {
    if error.is_builder() {
        CalendarError::InvalidResponse
    } else {
        CalendarError::Temporary
    }
}

/// Отличает некорректный JSON от временного обрыва при чтении ответа.
/// Переводит статусы Calendar API в стабильные ошибки приложения.
fn check_status(status: StatusCode) -> Result<(), CalendarError> {
    match status {
        StatusCode::OK => Ok(()),
        StatusCode::UNAUTHORIZED => Err(CalendarError::Unauthorized),
        StatusCode::FORBIDDEN => Err(CalendarError::Forbidden),
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => {
            Err(CalendarError::Temporary)
        }
        value if value.is_server_error() => Err(CalendarError::Temporary),
        _ => Err(CalendarError::InvalidResponse),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Создаёт событие с заданными UTC границами для проверки пересечения.
    fn event(starts_at: &str, ends_at: &str) -> CalendarEvent {
        CalendarEvent {
            id: Uuid::from_u128(1),
            calendar_id: Uuid::from_u128(2),
            owner_user_id: None,
            participant_ids: None,
            participants_can_edit: None,
            title: "demo".into(),
            starts_at: starts_at.into(),
            ends_at: ends_at.into(),
            description: None,
            location: None,
        }
    }

    /// Принимает реальную григорианскую дату и упорядочивает микросекунды.
    #[test]
    fn utc_range_checks_date_and_fractional_precision() {
        assert!(
            CalendarRange::new("2024-02-29T10:00:00.1Z", "2024-02-29T10:00:00.100001Z").is_ok()
        );
        assert_eq!(
            CalendarRange::new("2023-02-29T10:00:00Z", "2023-03-01T10:00:00Z"),
            Err(CalendarError::Validation)
        );
        assert_eq!(
            CalendarRange::new("2024-01-01T00:00:00+00:00", "2024-01-02T00:00:00Z"),
            Err(CalendarError::Validation)
        );
    }

    /// Не включает событие, начинающееся ровно на исключённой границе окна.
    #[test]
    fn event_overlap_uses_half_open_utc_bounds() {
        let range = CalendarRange::new("2026-01-01T00:00:00Z", "2026-01-02T00:00:00Z").unwrap();
        assert!(overlaps(
            &event("2026-01-01T23:00:00Z", "2026-01-02T00:00:00Z"),
            &range
        ));
        assert!(!overlaps(
            &event("2026-01-02T00:00:00Z", "2026-01-02T01:00:00Z"),
            &range
        ));
        assert!(!overlaps(
            &event("2025-12-31T23:00:00Z", "2026-01-01T00:00:00Z"),
            &range
        ));
    }

    /// Сохраняет разницу между запретом и неизвестной HTML-страницей ошибки.
    #[test]
    fn status_mapping_keeps_forbidden_distinct_from_unknown_404() {
        assert_eq!(
            check_status(StatusCode::FORBIDDEN),
            Err(CalendarError::Forbidden)
        );
        assert_eq!(
            check_status(StatusCode::NOT_FOUND),
            Err(CalendarError::InvalidResponse)
        );
        assert_eq!(
            check_status(StatusCode::INTERNAL_SERVER_ERROR),
            Err(CalendarError::Temporary)
        );
    }
}
