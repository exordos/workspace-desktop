//! Передаёт результат публичной проверки организации из общего ядра в Kotlin.

use workspace_core::messenger::organization as core;

/// Подтверждённые адрес и название для формы входа.
#[derive(Debug, Eq, PartialEq, uniffi::Record)]
pub struct OrganizationSettings {
    pub origin: String, // Нормализованный HTTPS-адрес для входа.
    pub name: String,   // Название, объявленное сервером.
}

/// Категория ошибки для локализации в Android.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum OrganizationCheckError {
    #[error("invalid Workspace server address")]
    InvalidAddress, // Адрес не соответствует правилам Workspace.
    #[error("Workspace organization is unavailable")]
    Unavailable, // Ответ не получен или сервер временно недоступен.
    #[error("Workspace server returned invalid public settings")]
    InvalidConfiguration, // Публичный ответ сервера не соответствует формату Workspace.
}

impl From<core::OrganizationCheckError> for OrganizationCheckError {
    /// Передаёт категорию ошибки ядра без исходного сетевого ответа.
    fn from(error: core::OrganizationCheckError) -> Self {
        match error {
            core::OrganizationCheckError::InvalidAddress => Self::InvalidAddress,
            core::OrganizationCheckError::Unavailable => Self::Unavailable,
            core::OrganizationCheckError::InvalidConfiguration => Self::InvalidConfiguration,
        }
    }
}

/// Проверяет организацию по HTTPS. Kotlin может отменить ожидание при закрытии формы.
#[uniffi::export(async_runtime = "tokio")]
pub async fn check_organization(
    address: String,
) -> Result<OrganizationSettings, OrganizationCheckError> {
    let settings = core::check_organization(&address).await?;
    Ok(OrganizationSettings {
        origin: settings.origin,
        name: settings.name,
    })
}

#[cfg(test)]
mod tests {
    use super::{OrganizationCheckError, check_organization};

    /// Проверяет, что некорректный адрес даёт типизированную ошибку UniFFI.
    #[tokio::test]
    async fn rejects_invalid_organization_address() {
        assert_eq!(
            check_organization("http://workspace.example".to_owned()).await,
            Err(OrganizationCheckError::InvalidAddress)
        );
    }
}
