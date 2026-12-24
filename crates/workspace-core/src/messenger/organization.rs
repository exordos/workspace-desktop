//! Проверяет адрес и публичные настройки организации Workspace до входа.

use super::MessengerSource;
use crate::{auth::IamClient, iam_http::WorkspaceIamHttp, runtime::SourceError};

/// Адрес и название, подтверждённые публичным ответом Workspace.
#[derive(Debug, Eq, PartialEq)]
pub struct VerifiedOrganization {
    pub origin: String, // Нормализованный HTTPS-адрес для входа.
    pub name: String,   // Название, объявленное сервером.
}

/// Причина, по которой не удалось проверить организацию до входа.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum OrganizationCheckError {
    #[error("invalid Workspace server address")]
    InvalidAddress, // Адрес не соответствует правилам Workspace.
    #[error("Workspace organization is unavailable")]
    Unavailable, // Ответ не получен или сервер временно недоступен.
    #[error("Workspace server returned invalid public settings")]
    InvalidConfiguration, // Публичный ответ сервера не соответствует формату Workspace.
}

impl From<SourceError> for OrganizationCheckError {
    /// Переводит ошибки публичного запроса в причины, доступные до входа.
    fn from(error: SourceError) -> Self {
        match error {
            SourceError::Temporary => Self::Unavailable,
            SourceError::Unauthorized
            | SourceError::Forbidden
            | SourceError::InvalidResponse
            | SourceError::CursorPruned => Self::InvalidConfiguration,
        }
    }
}

/// Нормализует адрес, затем читает публичное название по HTTPS без данных аккаунта.
pub async fn check_organization(
    address: &str,
) -> Result<VerifiedOrganization, OrganizationCheckError> {
    let origin = WorkspaceIamHttp::new()
        .normalize_server(address)
        .map_err(|_| OrganizationCheckError::InvalidAddress)?;
    let source = MessengerSource::new()?;
    let settings = source.organization_settings(&origin).await?;
    Ok(VerifiedOrganization {
        origin,
        name: settings.name,
    })
}

#[cfg(test)]
mod tests {
    use super::{OrganizationCheckError, check_organization};

    /// Отклоняет неверный адрес раньше настройки сетевого клиента.
    #[tokio::test]
    async fn rejects_invalid_address() {
        assert_eq!(
            check_organization("http://workspace.example").await,
            Err(OrganizationCheckError::InvalidAddress)
        );
    }
}
