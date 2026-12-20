//! Читает и создаёт подключения CalDAV через Workspace REST API.
//! Проверяет владельца и сверяет неизвестный итог создания по UUID запроса.

use reqwest::{Response, StatusCode, Url, header::ACCEPT};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use super::{ApiError, CalendarClient, CalendarError, check_status};
use crate::{
    auth::{AuthError, Service, SessionStatus},
    context::{OwnerContext, SessionGeneration},
    workspace_direct::https_origin,
};

const EXTERNAL_ACCOUNTS: &str = "/api/workspace/v1/external_accounts/";
const PROVIDER: &str = "caldav";

/// Безопасные данные подключения для экрана календаря.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalDavConnection {
    pub id: Uuid,             // UUID подключения в Workspace.
    pub status: CalDavStatus, // Состояние синхронизации, которое сообщил сервер.
    pub disabled: bool,       // Сервер приостановил подключение.
}

/// Состояние подключения, которое выставляет сервер.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CalDavStatus {
    New,     // Подключение создано, первый импорт ещё не завершён.
    Syncing, // Работает синхронизация.
    Active,  // Первый импорт успешно завершился.
    Error,   // Сервер сообщил о сбое подключения.
    #[serde(other)]
    Unknown, // Сервер прислал незнакомое состояние.
}

/// Ошибки подключения с фиксированным текстом без ответа сервера.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum CalDavError {
    #[error(transparent)]
    Auth(#[from] AuthError), // IAM не выдал токен или поколение уже не активно.
    #[error("the CalDAV account API did not accept the session token")]
    Unauthorized, // Сервер не принял токен текущей сессии.
    #[error("access to CalDAV connections is denied")]
    Forbidden, // Сервер запретил операцию.
    #[error("the CalDAV connection did not pass validation")]
    Validation, // Данные подключения некорректны.
    #[error("the CalDAV account API is temporarily unavailable")]
    Unavailable, // Сетевой сбой или временный серверный ответ.
    #[error("unexpected response from the CalDAV account API")]
    InvalidResponse, // Неверный формат или идентичность записи.
    #[error("the outcome of creating CalDAV connection {0} could not be confirmed")]
    UnknownOutcome(Uuid), // UUID попытки, который нужно сохранить до сверки.
}

impl From<CalendarError> for CalDavError {
    /// Переводит ошибки общего клиента календаря.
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

/// Поля запроса создания, которые нужны Workspace API.
#[derive(Serialize)]
struct CreateConnection<'a> {
    uuid: Uuid,                   // UUID, который назначил клиент.
    provider: &'static str,       // Провайдер подключения.
    settings: CalDavSettings<'a>, // Настройки только для тела HTTPS запроса.
}

/// Данные подключения, которые сериализуются в запрос создания.
#[derive(Serialize)]
struct CalDavSettings<'a> {
    url: &'a str,      // HTTPS адрес CalDAV.
    username: &'a str, // Логин на сервере CalDAV.
    password: &'a str, // Пароль на сервере CalDAV.
}

/// Проверяемая часть ответа Workspace, без настроек и текста ошибки провайдера.
#[derive(Deserialize)]
struct ConnectionRow {
    uuid: Uuid,                // UUID подключения в Workspace.
    project_id: String,        // Проект, которому принадлежит подключение.
    provider: String,          // Провайдер подключения.
    capabilities: Vec<String>, // Доступные сервисы Workspace для этой записи.
    status: CalDavStatus,      // Состояние синхронизации.
    disabled: bool,            // Сервер приостановил подключение.
}

impl ConnectionRow {
    /// Проверяет владельца и ожидаемый UUID перед выдачей записи экрану.
    fn into_connection(
        self,
        owner: &OwnerContext,
        expected_id: Option<Uuid>,
    ) -> Result<CalDavConnection, CalendarError> {
        if self.uuid.is_nil()
            || expected_id.is_some_and(|id| id != self.uuid)
            || !self.project_id.eq_ignore_ascii_case(&owner.project_id)
            || self.provider != PROVIDER
            || !self.capabilities.iter().any(|value| value == "calendar")
        {
            return Err(CalendarError::InvalidResponse);
        }
        Ok(CalDavConnection {
            id: self.uuid,
            status: self.status,
            disabled: self.disabled,
        })
    }
}

impl CalendarClient {
    /// Возвращает подключения CalDAV владельца с учётом всех страниц.
    pub async fn caldav_connections(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Vec<CalDavConnection>, CalDavError> {
        Ok(self
            .read_pages(
                owner,
                generation,
                EXTERNAL_ACCOUNTS,
                vec![("provider", PROVIDER.into())],
                |row: ConnectionRow| row.into_connection(owner, None),
            )
            .await?)
    }

    /// Возвращает подключение или подтверждённое сервером отсутствие записи.
    pub async fn caldav_connection(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<Option<CalDavConnection>, CalDavError> {
        if id.is_nil() {
            return Err(CalDavError::Validation);
        }
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Calendar, generation)
            .await?;
        let mut url = https_origin(&owner.server).ok_or(CalDavError::InvalidResponse)?;
        url.set_path(&format!("{EXTERNAL_ACCOUNTS}{id}"));
        self.check_active(owner, generation)?;
        let response = self
            .client
            .get(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .send()
            .await;
        self.check_active(owner, generation)?;
        let response = response.map_err(|_| CalDavError::Unavailable)?;
        if response.status() == StatusCode::NOT_FOUND {
            let body = response.bytes().await;
            self.check_active(owner, generation)?;
            let error: ApiError =
                serde_json::from_slice(&body.map_err(|_| CalDavError::Unavailable)?)
                    .map_err(|_| CalDavError::InvalidResponse)?;
            return if error.kind == "RecordNotFound" {
                Ok(None)
            } else {
                Err(CalDavError::InvalidResponse)
            };
        }
        check_status(response.status())?;
        self.decode_caldav_connection(owner, generation, id, response)
            .await
            .map(Some)
    }

    /// Отправляет создание один раз и сверяет неопределённый ответ по исходному UUID.
    pub async fn create_caldav_connection(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        url: &str,
        username: &str,
        password: String,
    ) -> Result<CalDavConnection, CalDavError> {
        let url = validate_caldav_url(url).ok_or(CalDavError::Validation)?;
        if id.is_nil() || username.trim().is_empty() || password.is_empty() {
            return Err(CalDavError::Validation);
        }
        let token = self
            .auth
            .access_token_for_generation(owner, Service::Calendar, generation)
            .await?;
        let mut workspace = https_origin(&owner.server).ok_or(CalDavError::InvalidResponse)?;
        workspace.set_path(EXTERNAL_ACCOUNTS);
        let request = self
            .client
            .post(workspace)
            .header(ACCEPT, "application/json")
            .bearer_auth(token)
            .json(&CreateConnection {
                uuid: id,
                provider: PROVIDER,
                settings: CalDavSettings {
                    url: url.as_str(),
                    username,
                    password: &password,
                },
            });
        // Дальше пароль нужен только в сериализованном теле запроса.
        drop(password);
        self.check_active(owner, generation)?;
        let response = request.send().await;
        self.check_caldav_attempt(owner, generation, id)?;
        if let Ok(response) = response {
            match response.status() {
                StatusCode::CREATED => {
                    match self
                        .decode_caldav_connection(owner, generation, id, response)
                        .await
                    {
                        Ok(connection) => return Ok(connection),
                        Err(_) => self.check_caldav_attempt(owner, generation, id)?,
                    }
                }
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                    return Err(CalDavError::Validation);
                }
                StatusCode::UNAUTHORIZED => return Err(CalDavError::Unauthorized),
                StatusCode::FORBIDDEN => return Err(CalDavError::Forbidden),
                _ => {}
            }
        }

        // Таймаут, конфликт и неверный ответ могли произойти уже после записи.
        let confirmed = self.caldav_connection(owner, generation, id).await;
        self.check_caldav_attempt(owner, generation, id)?;
        match confirmed {
            Ok(Some(connection)) => Ok(connection),
            _ => Err(CalDavError::UnknownOutcome(id)),
        }
    }

    /// Различает смену поколения и потерю доступа во время отправленной попытки.
    fn check_caldav_attempt(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<(), CalDavError> {
        if let Err(error) = self.check_active(owner, generation) {
            let same_session = self.auth.snapshot().iter().any(|session| {
                &session.context == owner
                    && session.generation == generation
                    && session.status != SessionStatus::SigningOut
            });
            return Err(if same_session {
                CalDavError::UnknownOutcome(id)
            } else {
                error.into()
            });
        }
        Ok(())
    }

    /// Разбирает ответ операции и проверяет, что сессия всё ещё действует.
    async fn decode_caldav_connection(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        response: Response,
    ) -> Result<CalDavConnection, CalDavError> {
        let body = response.bytes().await;
        self.check_active(owner, generation)?;
        let row: ConnectionRow =
            serde_json::from_slice(&body.map_err(|_| CalDavError::Unavailable)?)
                .map_err(|_| CalDavError::InvalidResponse)?;
        let connection = row.into_connection(owner, Some(id))?;
        self.check_active(owner, generation)?;
        Ok(connection)
    }
}

/// Проверяет HTTPS адрес без учётных данных, строки запроса и фрагмента.
fn validate_caldav_url(input: &str) -> Option<Url> {
    let input = input.trim();
    let (_, address) = input.split_once("://")?;
    let authority = address.split('/').next()?;
    // Парсер URL нормализует пустой userinfo, поэтому проверяем и исходный адрес.
    if authority.is_empty()
        || authority.contains('@')
        || input.contains('\\')
        || input.chars().any(|ch| ch.is_control())
    {
        return None;
    }
    let url = Url::parse(input).ok()?;
    (url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}
