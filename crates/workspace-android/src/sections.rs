//! Передаёт Kotlin общие категории ошибок при чтении рабочих разделов профиля.

use workspace_core::auth::{AuthError, IamError};

use crate::session::SessionError;

/// Причина, по которой экран не смог прочитать данные выбранного входа.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum SectionReadError {
    #[error("Workspace session is stale")]
    StaleSession, // Профиль или нужное поколение уже недоступны.
    #[error("Workspace service denied access")]
    Denied, // У текущего входа нет доступа к данным.
    #[error("Workspace service is unavailable")]
    Unavailable, // Сервис, сеть или ответ непригодны для чтения.
    #[error("invalid Workspace section request")]
    InvalidInput, // Идентификатор или диапазон не прошёл проверку.
    #[error("Workspace record was not found")]
    NotFound, // Запрошенная карточка исчезла из доступных данных.
}

/// Причина, по которой не удалось подтвердить команду записи рабочего раздела.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum SectionWriteError {
    #[error("Workspace session is stale")]
    StaleSession, // Профиль или нужное поколение уже недоступны.
    #[error("Workspace service denied the change")]
    Denied, // У текущего входа нет права на команду.
    #[error("Workspace write is unavailable")]
    Unavailable, // Команда не была подтверждена до отправки.
    #[error("invalid Workspace form value")]
    InvalidInput, // Поля формы или идентификатор не прошли проверку.
    #[error("Workspace record was not found")]
    NotFound, // Запрошенная запись пропала.
    #[error("Workspace record changed before this update")]
    Conflict, // Версия записи или назначение изменились.
    #[error("Workspace write outcome could not be confirmed")]
    UnknownOutcome, // Сервер мог применить запись. Для сверки нужны те же данные.
}

impl From<SectionReadError> for SectionWriteError {
    /// Переносит ошибку предварительного чтения в результат команды записи.
    fn from(error: SectionReadError) -> Self {
        match error {
            SectionReadError::StaleSession => Self::StaleSession,
            SectionReadError::Denied => Self::Denied,
            SectionReadError::Unavailable => Self::Unavailable,
            SectionReadError::InvalidInput => Self::InvalidInput,
            SectionReadError::NotFound => Self::NotFound,
        }
    }
}

impl From<AuthError> for SectionWriteError {
    /// Различает необходимость повторного входа и временный сбой команды.
    fn from(error: AuthError) -> Self {
        SectionReadError::from(error).into()
    }
}

impl From<SessionError> for SectionWriteError {
    /// Отзывает запись при закрытом профиле и старом поколении.
    fn from(error: SessionError) -> Self {
        SectionReadError::from(error).into()
    }
}

impl From<SessionError> for SectionReadError {
    /// Отличает устаревший экран от временного сбоя профиля.
    fn from(error: SessionError) -> Self {
        match error {
            SessionError::Closed | SessionError::SessionUnavailable => Self::StaleSession,
            _ => Self::Unavailable,
        }
    }
}

impl From<AuthError> for SectionReadError {
    /// Не передаёт экрану данные исходного запроса авторизации.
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

/// Проверяет серверный UUID до передачи запроса в Core.
pub(crate) fn parse_resource(value: &str) -> Result<uuid::Uuid, SectionReadError> {
    let id = uuid::Uuid::parse_str(value).map_err(|_| SectionReadError::InvalidInput)?;
    if id.is_nil() {
        return Err(SectionReadError::InvalidInput);
    }
    Ok(id)
}
