//! Проверяет организацию до ввода учётных данных и передаёт результат в мобильную оболочку.

use std::fmt;

use tokio::runtime::Builder;
use workspace_core::messenger::organization as core;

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

impl From<core::OrganizationCheckError> for OrganizationCheckError {
    /// Сохраняет категории ошибок, доступные Swift.
    fn from(error: core::OrganizationCheckError) -> Self {
        match error {
            core::OrganizationCheckError::InvalidAddress => Self::InvalidAddress,
            core::OrganizationCheckError::Unavailable => Self::Unavailable,
            core::OrganizationCheckError::InvalidConfiguration => Self::InvalidConfiguration,
        }
    }
}

/// Проверяет публичные настройки организации через HTTPS. Вызывайте вне главного потока.
#[uniffi::export]
pub fn check_organization(address: String) -> Result<OrganizationSettings, OrganizationCheckError> {
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|_| OrganizationCheckError::Unavailable)?;
    let settings = runtime.block_on(core::check_organization(&address))?;
    Ok(OrganizationSettings {
        origin: settings.origin,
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
