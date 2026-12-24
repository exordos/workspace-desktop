//! Выполняет публичную проверку поддержки APNs и авторизованные PUT и DELETE регистрации.

use reqwest::{Certificate, Client, Method, RequestBuilder, StatusCode, header::ACCEPT};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    context::OwnerContext,
    workspace_direct::{WorkspaceRoute, https_origin},
};

use super::{ApnsDelivery, ApnsEnvironment, PushRegistrationError, journal::Registration};

/// Клиент Workspace для регистрации мобильной доставки.
pub(super) struct PushHttp(Client); // HTTPS с системной проверкой сервера, без редиректов.

/// Часть публичных настроек, объявляющая поддержку APNs.
#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    apns_push_notifications_enabled: bool, // Старый сервер не возвращает поле.
    #[serde(default)]
    apns_app_ids: Vec<String>, // Только приложения с настроенным маршрутом.
}

/// Тело регистрации из серверного контракта Workspace.
#[derive(Serialize)]
struct WireDevice<'a> {
    app_id: &'a str,                // Bundle ID подписанного приложения.
    transport: &'static str,        // apns или apns_sandbox.
    platform: &'static str,         // ios для обоих окружений.
    registration_token: &'a str,    // Байты APNs в lowercase hex.
    encryption: WireEncryption<'a>, // Публичные данные для шифрования превью.
}

/// Ключ превью в формате Workspace push_devices.
#[derive(Serialize)]
struct WireEncryption<'a> {
    kind: &'static str,      // Дискриминатор HPKE.
    algorithm: &'static str, // Согласованный набор алгоритмов HPKE.
    key_uuid: Uuid,          // Идентификатор пары ключей.
    public_key: &'a str,     // Публичный ключ в base64url без заполнения.
}

/// Поля владельца из подтверждения сервера. Токен и шифрование из ответа не используются.
#[derive(Deserialize)]
struct ConfirmedDevice {
    app_id: Option<String>, // Старый сервер не подтверждает маршрут приложения.
    uuid: Uuid,             // UUID, который принял сервер.
    project_id: Uuid,       // Проект авторизованного запроса.
    user_uuid: Uuid,        // Пользователь авторизованного запроса.
}

impl PushHttp {
    /// Применяет общий маршрут Workspace и системное доверие для iOS.
    pub(super) fn new(certificate: Option<Certificate>) -> Result<Self, PushRegistrationError> {
        WorkspaceRoute::System
            .https(certificate)
            .build()
            .map(Self)
            .map_err(|_| PushRegistrationError::Retryable)
    }

    /// Читает настройку без токена доступа.
    pub(super) async fn enabled(
        &self,
        owner: &OwnerContext,
        application_id: &str,
    ) -> Result<bool, PushRegistrationError> {
        let mut url = https_origin(&owner.server).ok_or(PushRegistrationError::InvalidInput)?;
        url.set_path("/api/workspace/v1/messenger/server_settings");
        let response = self
            .0
            .get(url)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(network_error)?;
        if response.status() != StatusCode::OK {
            return Err(status_error(response.status()));
        }
        let settings: Settings = response.json().await.map_err(network_error)?;
        // Общий флаг старого сервера относится только к прежнему iOS-клиенту.
        Ok(settings.apns_push_notifications_enabled
            && settings.apns_app_ids.iter().any(|id| id == application_id))
    }

    /// Отправляет адрес и открытый ключ. Подтверждает UUID и точного владельца ответа.
    pub(super) async fn put(
        &self,
        owner: &OwnerContext,
        access: &str,
        registration: &Registration,
        application_id: &str,
        delivery: ApnsDelivery,
    ) -> Result<(), PushRegistrationError> {
        let ApnsDelivery::Allowed { environment, token } = delivery else {
            return Err(PushRegistrationError::InvalidInput);
        };
        let project_id =
            Uuid::parse_str(&owner.project_id).map_err(|_| PushRegistrationError::InvalidInput)?;
        let user_uuid =
            Uuid::parse_str(&owner.user_id).map_err(|_| PushRegistrationError::InvalidInput)?;
        let token = token.hex();
        let response = self
            .request(Method::PUT, owner, access, registration.id)?
            .json(&WireDevice {
                app_id: application_id,
                transport: match environment {
                    ApnsEnvironment::Sandbox => "apns_sandbox",
                    ApnsEnvironment::Production => "apns",
                },
                platform: "ios",
                registration_token: &token,
                encryption: WireEncryption {
                    kind: "HPKE",
                    algorithm: "HPKE-v1-BASE-X25519-HKDF-SHA256-AES-256-GCM",
                    key_uuid: registration.key_id,
                    public_key: &registration.public_key,
                },
            })
            .send()
            .await
            .map_err(network_error)?;
        if !matches!(response.status(), StatusCode::OK | StatusCode::CREATED) {
            return Err(status_error(response.status()));
        }
        let confirmed: ConfirmedDevice = response.json().await.map_err(network_error)?;
        if confirmed.uuid != registration.id
            || confirmed.app_id.as_deref() != Some(application_id)
            || confirmed.project_id != project_id
            || confirmed.user_uuid != user_uuid
        {
            return Err(PushRegistrationError::Rejected);
        }
        Ok(())
    }

    /// Снимает UUID с токеном исходного владельца. Backend возвращает 204 и при повторном снятии.
    pub(super) async fn delete(
        &self,
        owner: &OwnerContext,
        access: &str,
        id: Uuid,
    ) -> Result<(), PushRegistrationError> {
        let response = self
            .request(Method::DELETE, owner, access, id)?
            .send()
            .await
            .map_err(network_error)?;
        if response.status() != StatusCode::NO_CONTENT {
            return Err(status_error(response.status()));
        }
        Ok(())
    }

    /// Создаёт запрос только к HTTPS-адресу из текущего входа.
    fn request(
        &self,
        method: Method,
        owner: &OwnerContext,
        access: &str,
        id: Uuid,
    ) -> Result<RequestBuilder, PushRegistrationError> {
        let mut url = https_origin(&owner.server).ok_or(PushRegistrationError::InvalidInput)?;
        url.set_path(&format!("/api/workspace/v1/push_devices/{id}"));
        Ok(self
            .0
            .request(method, url)
            .header(ACCEPT, "application/json")
            .bearer_auth(access))
    }
}

/// Возвращает категорию ошибки без тела ответа и полей HTTPS-запроса.
fn status_error(status: StatusCode) -> PushRegistrationError {
    if status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
        )
    {
        PushRegistrationError::Retryable
    } else {
        PushRegistrationError::Rejected
    }
}

/// Не передаёт вызывающему коду сообщение reqwest.
fn network_error(error: reqwest::Error) -> PushRegistrationError {
    if error.is_decode() {
        PushRegistrationError::Rejected
    } else {
        PushRegistrationError::Retryable
    }
}
