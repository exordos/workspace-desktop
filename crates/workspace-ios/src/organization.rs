//! Проверяет организацию до ввода учётных данных и передаёт результат в мобильную оболочку.

use std::fmt;

use tokio::runtime::Builder;
use workspace_core::{
    auth::IamClient, iam_http::WorkspaceIamHttp, messenger::MessengerSource, runtime::SourceError,
};

/// Подтверждённый адрес и название организации для экрана входа.
#[derive(uniffi::Record, Debug, Eq, PartialEq)]
pub struct OrganizationSettings {
    pub origin: String, // Нормализованный HTTPS-адрес для последующего входа.
    pub name: String,   // Название организации, объявленное сервером.
}

/// Причина сбоя проверки, которую оболочка может перевести для пользователя.
#[derive(uniffi::Error, Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrganizationCheckError {
    InvalidAddress,       // Адрес не прошёл правила IAM для Workspace.
    Unavailable,          // Запрос не удалось отправить или получить временно.
    InvalidConfiguration, // Публичный ответ сервера не соответствует формату Workspace.
}

impl fmt::Display for OrganizationCheckError {
    /// Показывает только категорию, без введённого адреса или сетевого ответа.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for OrganizationCheckError {}

/// Проверяет публичные настройки организации через HTTPS. Вызывайте вне главного потока.
#[uniffi::export]
pub fn check_organization(address: String) -> Result<OrganizationSettings, OrganizationCheckError> {
    let origin = WorkspaceIamHttp::new()
        .normalize_server(&address)
        .map_err(|_| OrganizationCheckError::InvalidAddress)?;
    let source = MessengerSource::new().map_err(|_| OrganizationCheckError::Unavailable)?;
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|_| OrganizationCheckError::Unavailable)?;
    let settings = runtime
        .block_on(source.organization_settings(&origin))
        .map_err(|error| match error {
            SourceError::Temporary => OrganizationCheckError::Unavailable,
            SourceError::Unauthorized
            | SourceError::Forbidden
            | SourceError::InvalidResponse
            | SourceError::CursorPruned => OrganizationCheckError::InvalidConfiguration,
        })?;
    Ok(OrganizationSettings {
        origin,
        name: settings.name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Отклоняет неподходящий адрес до отправки запроса.
    #[test]
    fn rejects_invalid_address() {
        assert_eq!(
            check_organization("http://workspace.example".into()),
            Err(OrganizationCheckError::InvalidAddress)
        );
    }
}
