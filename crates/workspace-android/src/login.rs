//! Передаёт Kotlin проекты и типизированные ошибки входа. Здесь также освобождается поздняя попытка.

use workspace_core::auth::{
    Auth, AuthError, IamError, LoginAttempt as CoreLoginAttempt, LoginFormError,
};

use crate::session::SessionError;

/// Проект из списка, который IAM подтвердил для этой попытки.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct LoginProject {
    pub id: String,                      // Идентификатор проекта для подтверждения.
    pub name: String,                    // Название проекта в списке.
    pub organization_id: Option<String>, // Организация, если её указал IAM.
}

/// Данные для продолжения входа на экране выбора проекта.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct LoginAttempt {
    pub id: u64,                     // Идентификатор для подтверждения или отмены.
    pub projects: Vec<LoginProject>, // Доступные проекты из ответа IAM.
}

/// Категория ошибки для формы входа без ответа IAM или учётных данных.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum LoginError {
    #[error("invalid Workspace server address")]
    InvalidServer, // Адрес Workspace не подходит для HTTPS-запроса.
    #[error("IAM requires a one-time code")]
    OtpRequired, // Перед запросом нужно ввести одноразовый код.
    #[error("IAM rejected the one-time code")]
    InvalidOtp, // Переданный код не подошёл.
    #[error("IAM rejected the sign-in credentials")]
    InvalidCredentials, // Не подошли учётные данные или они принадлежат другому пользователю.
    #[error("Workspace sign-in is temporarily unavailable")]
    TemporarilyUnavailable, // Временный сбой IAM. Доступен повтор.
    #[error("Workspace sign-in attempt is unavailable")]
    AttemptUnavailable, // Попытка истекла, отменена или уже завершена.
    #[error("Workspace project is unavailable for this sign-in")]
    UnknownProject, // IAM не подтвердил такой проект для этой попытки.
    #[error("IAM returned no projects for sign-in")]
    NoProjects, // Список проектов пуст.
    #[error("IAM returned an invalid sign-in response")]
    InvalidResponse, // Публичный контракт ответа нарушен.
    #[error("Workspace sign-in storage is unavailable")]
    Storage, // Запись аккаунта или защищённое хранилище недоступны.
    #[error("Workspace sign-in worker is unavailable")]
    WorkerUnavailable, // Фоновая работа профиля недоступна.
    #[error("Workspace profile is closed")]
    Closed, // Оболочка закрыла профиль.
}

impl From<LoginFormError> for LoginError {
    /// Сохраняет различие между запросом кода, неверным кодом и отсутствием проектов.
    fn from(error: LoginFormError) -> Self {
        match error {
            LoginFormError::Auth(error) => error.into(),
            LoginFormError::InvalidOtp => Self::InvalidOtp,
            LoginFormError::NoProjects => Self::NoProjects,
        }
    }
}

impl From<AuthError> for LoginError {
    /// Передаёт категорию Auth через UniFFI без исходных деталей.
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
            | AuthError::SessionUnavailable
            | AuthError::ReauthenticationRequired => Self::AttemptUnavailable,
            AuthError::UnknownProject => Self::UnknownProject,
            AuthError::Storage(_) | AuthError::LogoutPending => Self::Storage,
            AuthError::WorkerUnavailable => Self::WorkerUnavailable,
        }
    }
}

impl From<SessionError> for LoginError {
    /// Различает остановленный профиль и сбой выполнения операции.
    fn from(error: SessionError) -> Self {
        match error {
            SessionError::Closed => Self::Closed,
            SessionError::Storage | SessionError::LogoutPending => Self::Storage,
            SessionError::WorkerUnavailable => Self::WorkerUnavailable,
            SessionError::SessionUnavailable => Self::AttemptUnavailable,
            SessionError::TemporarilyUnavailable => Self::TemporarilyUnavailable,
        }
    }
}

/// Удерживает ID, пока ответ не передан ожидающей Kotlin-корутине.
pub(crate) struct PendingLogin {
    auth: Auth,                        // Владелец незавершённой попытки.
    attempt: Option<CoreLoginAttempt>, // None после передачи ID в Kotlin.
}

impl PendingLogin {
    /// Связывает успешный ответ IAM с текущим Auth.
    pub(crate) fn new(auth: Auth, attempt: CoreLoginAttempt) -> Self {
        Self {
            auth,
            attempt: Some(attempt),
        }
    }

    /// Передаёт ID и проекты форме, которая теперь отвечает за отмену.
    pub(crate) fn deliver(mut self) -> LoginAttempt {
        let attempt = self
            .attempt
            .take()
            .expect("форма получает попытку один раз");
        LoginAttempt {
            id: attempt.id.0,
            projects: attempt
                .projects
                .into_iter()
                .map(|project| LoginProject {
                    id: project.id,
                    name: project.name,
                    organization_id: project.organization_id,
                })
                .collect(),
        }
    }
}

impl Drop for PendingLogin {
    /// Освобождает попытку, если Kotlin прекратил ждать завершения входа.
    fn drop(&mut self) {
        if let Some(attempt) = &self.attempt {
            self.auth.cancel_login(attempt.id);
        }
    }
}
