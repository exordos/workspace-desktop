//! Проверяет поддержку транспорта и выполняет авторизованные операции регистрации.

use reqwest::{Certificate, Client, Method, RequestBuilder, StatusCode, header::ACCEPT};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    context::OwnerContext,
    workspace_direct::{WorkspaceRoute, https_origin},
};

use super::{Platform, PushAddress, PushRegistrationError, journal::Registration};

/// Клиент Workspace для регистрации мобильной доставки.
pub(super) struct PushHttp(Client); // HTTPS с системной проверкой сервера, без редиректов.

/// Публичные настройки мобильной доставки Workspace.
#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    apns_push_notifications_enabled: bool, // Старый сервер не возвращает поле.
    #[serde(default)]
    push_notifications_enabled: bool, // Флаг FCM из договора Android.
    organization_uuid: Option<serde_json::Value>, // UUID установки для проверки области FCM.
}

/// Настройка, подтверждённая для выбранной платформы.
pub(super) enum Support {
    Disabled,  // Сервер не включает доставку для этого транспорта.
    Apns,      // Сервер включает доставку APNs.
    Fcm(Uuid), // Сервер включает FCM и подтвердил UUID установки.
}

/// Минимальное представление пользователя из проверки /me.
#[derive(Deserialize)]
struct OwnUser {
    uuid: Uuid, // UUID пользователя токена сессии Messenger.
}

/// Тело регистрации из серверного контракта Workspace.
#[derive(Serialize)]
struct WireDevice<'a> {
    transport: &'static str,        // Имя APNs или FCM.
    platform: &'static str,         // iOS или Android.
    registration_token: &'a str,    // Hex APNs или исходный текст FCM.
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
    uuid: Uuid,       // UUID, который принял сервер.
    project_id: Uuid, // Проект авторизованного запроса.
    user_uuid: Uuid,  // Пользователь авторизованного запроса.
}

impl PushHttp {
    /// Применяет общий маршрут Workspace и системную проверку сертификатов.
    pub(super) fn new(certificate: Option<Certificate>) -> Result<Self, PushRegistrationError> {
        WorkspaceRoute::System
            .https(certificate)
            .map_err(|_| PushRegistrationError::Retryable)?
            .build()
            .map(Self)
            .map_err(|_| PushRegistrationError::Retryable)
    }

    /// Читает настройку без токена доступа.
    pub(super) async fn support(
        &self,
        owner: &OwnerContext,
        platform: Platform,
    ) -> Result<Support, PushRegistrationError> {
        let mut url = https_origin(&owner.server).ok_or(PushRegistrationError::InvalidInput)?;
        url.set_path(match platform {
            Platform::Ios => "/api/workspace/v1/messenger/server_settings",
            Platform::Android => "/api/workspace/v1/messenger/server_settings/",
        });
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
        match platform {
            Platform::Ios if settings.apns_push_notifications_enabled => Ok(Support::Apns),
            Platform::Android if settings.push_notifications_enabled => {
                let Some(installation) = settings
                    .organization_uuid
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                    .filter(|value| !value.is_nil())
                else {
                    return Ok(Support::Disabled);
                };
                if owner.organization_id != owner.server
                    && Uuid::parse_str(&owner.organization_id).ok() != Some(installation)
                {
                    return Err(PushRegistrationError::Rejected);
                }
                Ok(Support::Fcm(installation))
            }
            _ => Ok(Support::Disabled),
        }
    }

    /// Подтверждает пользователя токена Messenger до регистрации FCM.
    pub(super) async fn verify_fcm_owner(
        &self,
        owner: &OwnerContext,
        access: &str,
    ) -> Result<(), PushRegistrationError> {
        let expected =
            Uuid::parse_str(&owner.user_id).map_err(|_| PushRegistrationError::InvalidInput)?;
        let mut url = https_origin(&owner.server).ok_or(PushRegistrationError::InvalidInput)?;
        url.set_path("/api/workspace/v1/messenger/me/");
        let response = self
            .0
            .get(url)
            .header(ACCEPT, "application/json")
            .bearer_auth(access)
            .send()
            .await
            .map_err(network_error)?;
        if response.status() != StatusCode::OK {
            return Err(status_error(response.status()));
        }
        let current: OwnUser = response.json().await.map_err(network_error)?;
        if current.uuid != expected {
            return Err(PushRegistrationError::Rejected);
        }
        Ok(())
    }

    /// Отправляет адрес и открытый ключ. Подтверждает UUID и точного владельца ответа.
    pub(super) async fn put(
        &self,
        owner: &OwnerContext,
        access: &str,
        registration: &Registration,
        platform: Platform,
        address: PushAddress,
    ) -> Result<(), PushRegistrationError> {
        let project_id =
            Uuid::parse_str(&owner.project_id).map_err(|_| PushRegistrationError::InvalidInput)?;
        let user_uuid =
            Uuid::parse_str(&owner.user_id).map_err(|_| PushRegistrationError::InvalidInput)?;
        let response = self
            .request(Method::PUT, owner, access, registration.id)?
            .json(&WireDevice {
                transport: address.transport,
                platform: match platform {
                    Platform::Ios => "ios",
                    Platform::Android => "android",
                },
                registration_token: &address.token,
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
