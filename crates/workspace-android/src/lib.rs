//! Связывает Android с общим ядром Workspace. Здесь доступна локальная проверка адреса организации.

mod organization;
#[cfg(target_os = "android")]
mod tls;

use workspace_core::{auth::IamClient, iam_http::WorkspaceIamHttp};

pub use organization::{OrganizationCheckError, OrganizationSettings, check_organization};

uniffi::setup_scaffolding!();

/// Причина, по которой ядро не смогло нормализовать адрес организации.
#[derive(Debug, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ServerAddressError {
    #[error("invalid Workspace server address")]
    InvalidServer, // Адрес не соответствует правилам Workspace.
}

/// Возвращает нормализованный HTTPS-адрес организации без сетевого запроса.
#[uniffi::export]
pub fn normalize_server(address: String) -> Result<String, ServerAddressError> {
    WorkspaceIamHttp::new()
        .normalize_server(&address)
        .map_err(|_| ServerAddressError::InvalidServer)
}

#[cfg(test)]
mod tests {
    use super::{ServerAddressError, normalize_server};

    /// Проверяет, что Kotlin получит адрес с явно указанным HTTPS.
    #[test]
    fn normalizes_address_without_scheme() {
        assert_eq!(
            normalize_server("demo.example".to_owned()),
            Ok("https://demo.example".to_owned())
        );
    }

    /// Проверяет, что открытый HTTP превращается в типизированную ошибку адаптера.
    #[test]
    fn reports_invalid_server_for_http_address() {
        assert_eq!(
            normalize_server("http://demo.example".to_owned()),
            Err(ServerAddressError::InvalidServer)
        );
    }
}
