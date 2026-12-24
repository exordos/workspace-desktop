//! Приводит ответ Auth к состояниям формы входа во всех клиентах.

use super::{Auth, AuthError, IamError, LoginAttempt};

/// Причина, по которой форма не может показать выбор проекта.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LoginFormError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Auth вернул обычную ошибку запроса или хранилища.
    #[error("IAM rejected the submitted one-time code")]
    InvalidOtp, // IAM повторно запросил OTP после передачи непустого кода.
    #[error("IAM returned no projects for sign-in")]
    NoProjects, // Ни один проект нельзя предложить пользователю.
}

impl Auth {
    /// Уточняет ошибку OTP и освобождает попытку, если выбрать проект невозможно.
    pub fn prepare_login_form(
        &self,
        result: Result<LoginAttempt, AuthError>,
        otp: Option<&str>,
    ) -> Result<LoginAttempt, LoginFormError> {
        match result {
            Err(AuthError::Iam(IamError::OtpRequired))
                if otp.is_some_and(|code| !code.trim().is_empty()) =>
            {
                Err(LoginFormError::InvalidOtp)
            }
            Ok(attempt) if attempt.projects.is_empty() => {
                self.cancel_login(attempt.id);
                Err(LoginFormError::NoProjects)
            }
            Ok(attempt) => Ok(attempt),
            Err(error) => Err(error.into()),
        }
    }
}
