//! Связывает Android-разрешение и адрес FCM с общим жизненным циклом регистрации.

use super::{WorkspaceProfile, on_blocking};
use crate::{
    secret_store::{AndroidSecretStore, AndroidSecrets},
    session::{OwnerContext, SessionError},
};
use std::sync::Arc;
use workspace_core::{
    context::SessionGeneration,
    push_registration::{
        FcmDelivery, FcmToken, PushRegistration, PushRegistrationError, PushRegistrationStatus,
    },
};

/// Результат проверки разрешения и системного поставщика адреса.
#[derive(uniffi::Enum)]
pub enum AndroidPushDelivery {
    Denied,              // Пользователь или ОС отключили уведомления.
    ProviderUnavailable, // У приложения нет настроенного адреса FCM.
    Allowed {
        token: String, // Адрес из SDK. Должен оставаться вне диагностических журналов.
    },
}

/// Подтверждённое состояние доставки выбранного входа.
#[derive(uniffi::Enum)]
pub enum AndroidPushRegistration {
    Registered {
        device_id: String, // Публичный UUID подтверждённой регистрации.
    },
    PermissionDenied,    // Локальное разрешение отозвано.
    ProviderUnavailable, // Поставщик токена недоступен.
    ServerDisabled,      // Организация не включает доставку FCM.
}

/// Ошибка регистрации без адреса, секрета или ответа сервера.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum AndroidPushError {
    #[error("the profile or session is stale")]
    StaleSession, // Профиль или вход уже закрыты.
    #[error("push registration is temporarily unavailable")]
    Retryable, // Ошибку сети или исполнителя можно повторить.
    #[error("protected registration storage is unavailable")]
    Storage, // Журнал или ключ недоступен.
    #[error("Workspace rejected the registration")]
    Rejected, // Поддержка или результат регистрации не подтверждены.
    #[error("invalid push registration input")]
    InvalidInput, // Адрес или идентификатор приложения отклонён.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Подключает отдельную область Keystore для журнала и ключей доставки.
    pub async fn attach_push_lifecycle(
        &self,
        storage: Arc<dyn AndroidSecretStore>,
    ) -> Result<(), AndroidPushError> {
        let services = self.services().map_err(AndroidPushError::from)?;
        let worker = on_blocking(move || PushRegistration::new(Arc::new(AndroidSecrets(storage))))
            .await
            .map_err(AndroidPushError::from)??;
        let closed = services.media_closed.borrow();
        if *closed {
            return Err(AndroidPushError::StaleSession);
        }
        services
            .push
            .set(Arc::new(worker))
            .map_err(|_| AndroidPushError::InvalidInput)
    }

    /// Сверяет доставку для точного владельца и поколения, полученных из Auth.
    pub async fn reconcile_android_push(
        &self,
        owner: OwnerContext,
        generation: u64,
        application_id: String,
        delivery: AndroidPushDelivery,
    ) -> Result<AndroidPushRegistration, AndroidPushError> {
        if !matches!(
            application_id.as_str(),
            "com.exordos.workspace.android" | "com.exordos.workspace.android.debug"
        ) {
            return Err(AndroidPushError::InvalidInput);
        }
        let services = self.services().map_err(AndroidPushError::from)?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let delivery = match delivery {
            AndroidPushDelivery::Denied => FcmDelivery::Denied,
            AndroidPushDelivery::ProviderUnavailable => FcmDelivery::Unavailable,
            AndroidPushDelivery::Allowed { token } => {
                FcmDelivery::Allowed(FcmToken::from_string(token)?)
            }
        };
        let Some(push) = services.push.get() else {
            services
                .auth
                .with_confirmed_generation(&owner, generation, || ())
                .map_err(PushRegistrationError::from)?;
            return Ok(AndroidPushRegistration::ProviderUnavailable);
        };
        let status = push
            .reconcile_fcm(
                &services.auth,
                &owner,
                generation,
                &application_id,
                delivery,
            )
            .await?;
        Ok(match status {
            PushRegistrationStatus::Registered(id) => AndroidPushRegistration::Registered {
                device_id: id.to_string(),
            },
            PushRegistrationStatus::PermissionDenied => AndroidPushRegistration::PermissionDenied,
            PushRegistrationStatus::ProviderUnavailable => {
                AndroidPushRegistration::ProviderUnavailable
            }
            PushRegistrationStatus::ServerDisabled => AndroidPushRegistration::ServerDisabled,
        })
    }
}

impl From<SessionError> for AndroidPushError {
    /// Сохраняет только причину закрытия профиля или недоступности исполнителя.
    fn from(error: SessionError) -> Self {
        match error {
            SessionError::Closed => Self::StaleSession,
            SessionError::Storage => Self::Storage,
            _ => Self::Retryable,
        }
    }
}

impl From<PushRegistrationError> for AndroidPushError {
    /// Передаёт безопасные категории ошибок Core через UniFFI.
    fn from(error: PushRegistrationError) -> Self {
        match error {
            PushRegistrationError::StaleSession => Self::StaleSession,
            PushRegistrationError::Retryable => Self::Retryable,
            PushRegistrationError::Storage => Self::Storage,
            PushRegistrationError::Rejected => Self::Rejected,
            PushRegistrationError::InvalidInput => Self::InvalidInput,
        }
    }
}
