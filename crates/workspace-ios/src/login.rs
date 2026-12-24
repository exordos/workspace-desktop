//! Передаёт операции входа между мобильной оболочкой и Auth.
//! Сначала описаны ответы и ошибки, затем вызовы общего ядра.

use std::fmt;

#[cfg(test)]
use workspace_core::auth::LoginAttemptId;
use workspace_core::{
    auth::{Auth, AuthError, IamError},
    context::{AccountId, OwnerContext as CoreOwnerContext},
};

/// Проект, доступный в рамках текущей попытки входа.
#[derive(uniffi::Record, Debug, PartialEq, Eq)]
pub struct LoginProject {
    pub id: String,                      // Идентификатор проекта для подтверждения.
    pub name: String,                    // Название проекта для списка.
    pub organization_id: Option<String>, // Организация. None, если IAM её не указал.
}

/// Попытка входа, которая ждёт выбора проекта.
#[derive(uniffi::Record, Debug, PartialEq, Eq)]
pub struct LoginAttempt {
    pub attempt_id: u64,             // Номер попытки для подтверждения и отмены.
    pub projects: Vec<LoginProject>, // Доступные проекты из ответа IAM.
}

/// Владелец и проект сессии, которую Auth уже сохранил.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct OwnerContext {
    pub account_id: String,      // Локальный идентификатор аккаунта.
    pub organization_id: String, // Организация или адрес сервера, если IAM её не указал.
    pub server: String,          // Нормализованный адрес сервера Workspace.
    pub project_id: String,      // Идентификатор выбранного проекта.
    pub user_id: String,         // Идентификатор пользователя на сервере.
}

impl From<CoreOwnerContext> for OwnerContext {
    /// Переносит контекст сохранённой сессии без данных авторизации.
    fn from(owner: CoreOwnerContext) -> Self {
        Self {
            account_id: owner.account_id.0,
            organization_id: owner.organization_id,
            server: owner.server,
            project_id: owner.project_id,
            user_id: owner.user_id,
        }
    }
}

impl From<OwnerContext> for CoreOwnerContext {
    /// Возвращает полный контекст для проверки владельца в Auth.
    fn from(owner: OwnerContext) -> Self {
        Self {
            account_id: AccountId(owner.account_id),
            organization_id: owner.organization_id,
            server: owner.server,
            project_id: owner.project_id,
            user_id: owner.user_id,
        }
    }
}

/// Причина сбоя входа, которую оболочка может обработать без ответа сервера.
#[derive(uniffi::Error, Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginError {
    InvalidServer,          // Адрес Workspace не подходит для HTTPS-запроса.
    OtpRequired,            // Сервер запросил одноразовый код.
    InvalidOtp,             // Сервер снова запросил код после отправки непустого кода.
    InvalidCredentials,     // IAM отклонил учётные данные.
    TemporarilyUnavailable, // Временный сбой IAM. Запрос можно повторить.
    AttemptUnavailable,     // Попытка истекла, отменена, занята или уже завершена.
    UnknownProject,         // Выбранный проект недоступен для этой попытки.
    NoProjects,             // IAM не вернул доступных проектов.
    InvalidResponse,        // IAM прислал неполные или несогласованные данные.
    Storage,                // Не удалось прочитать или сохранить данные аккаунта.
    WorkerUnavailable,      // Не удалось запустить фоновую работу Auth.
    Closed,                 // Оболочка закрыла авторизацию.
}

impl fmt::Display for LoginError {
    /// Показывает только название причины, без учётных данных и ответа IAM.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for LoginError {}

impl From<AuthError> for LoginError {
    /// Передаёт причину ошибки ядра как тип для мобильной формы.
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Iam(IamError::InvalidServer) => Self::InvalidServer,
            AuthError::Iam(IamError::OtpRequired) => Self::OtpRequired,
            AuthError::Iam(IamError::InvalidCredentials) | AuthError::RecoveryOwnerMismatch => {
                Self::InvalidCredentials
            }
            AuthError::Iam(IamError::Temporary) => Self::TemporarilyUnavailable,
            AuthError::Iam(IamError::InvalidResponse) => Self::InvalidResponse,
            AuthError::Iam(IamError::ReauthenticationRequired)
            | AuthError::AttemptUnavailable
            | AuthError::ReauthenticationRequired
            | AuthError::SessionUnavailable => Self::AttemptUnavailable,
            AuthError::UnknownProject => Self::UnknownProject,
            AuthError::Storage(_) | AuthError::LogoutPending => Self::Storage,
            AuthError::WorkerUnavailable => Self::WorkerUnavailable,
        }
    }
}

/// Различает первый запрос OTP и повторный запрос после отправки кода, как форма Desktop.
pub(crate) fn begin_with_auth(
    auth: &Auth,
    server: &str,
    login: &str,
    password: &str,
    otp: Option<&str>,
) -> Result<LoginAttempt, LoginError> {
    let attempt = match auth.begin_login(server, login, password, otp) {
        Ok(attempt) => attempt,
        Err(AuthError::Iam(IamError::OtpRequired))
            if otp.is_some_and(|code| !code.trim().is_empty()) =>
        {
            return Err(LoginError::InvalidOtp);
        }
        Err(error) => return Err(error.into()),
    };
    if attempt.projects.is_empty() {
        auth.cancel_login(attempt.id);
        return Err(LoginError::NoProjects);
    }
    Ok(LoginAttempt {
        attempt_id: attempt.id.0,
        projects: attempt
            .projects
            .into_iter()
            .map(|project| LoginProject {
                id: project.id,
                name: project.name,
                organization_id: project.organization_id,
            })
            .collect(),
    })
}

/// Просит Auth подтвердить выбор и отдаёт только сведения о владельце готовой сессии.
#[cfg(test)]
pub(crate) fn complete_with_auth(
    auth: &Auth,
    attempt_id: u64,
    project_id: &str,
) -> Result<OwnerContext, LoginError> {
    Ok(auth
        .complete_login(LoginAttemptId(attempt_id), project_id)?
        .into())
}

#[cfg(test)]
mod tests;
