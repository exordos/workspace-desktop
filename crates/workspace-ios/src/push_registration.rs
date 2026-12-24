//! Передаёт состояние APNs, владельца и поколение из Swift в общий цикл регистрации.

use std::{fmt, future::Future};

use workspace_core::push_registration::{
    ApnsDelivery, ApnsEnvironment, ApnsToken, PushRegistrationError, PushRegistrationStatus,
};

use crate::mobile_auth::on_worker;

/// Окружение APNs из профиля подписи.
#[derive(uniffi::Enum, Clone, Copy)]
pub enum MobileApnsEnvironment {
    Sandbox,    // Сборка для разработки.
    Production, // Сборка для распространения.
}

/// Результат проверки разрешения и получения токена в iOS.
#[derive(uniffi::Enum)]
pub enum MobilePushDelivery {
    Denied, // Устройство не разрешает доставку.
    Apns {
        environment: MobileApnsEnvironment, // Окружение, для которого выдан токен.
        token: Vec<u8>,                     // Байты Data из callback APNs.
    },
}

impl TryFrom<MobilePushDelivery> for ApnsDelivery {
    type Error = PushRegistrationError;

    /// Преобразует байты из Swift в проверенный адрес APNs ядра.
    fn try_from(value: MobilePushDelivery) -> Result<Self, Self::Error> {
        match value {
            MobilePushDelivery::Denied => Ok(Self::Denied),
            MobilePushDelivery::Apns { environment, token } => Ok(Self::Allowed {
                environment: match environment {
                    MobileApnsEnvironment::Sandbox => ApnsEnvironment::Sandbox,
                    MobileApnsEnvironment::Production => ApnsEnvironment::Production,
                },
                token: ApnsToken::from_bytes(token)?,
            }),
        }
    }
}

/// Результат сверки адреса для данного входа на устройстве.
#[derive(uniffi::Enum, Debug, Eq, PartialEq)]
pub enum MobilePushRegistrationStatus {
    Registered {
        registration_id: String, // UUID, который принял Workspace.
    },
    PermissionDenied, // Доставка запрещена на устройстве.
    ServerDisabled,   // Сервер не объявляет поддержку APNs.
}

impl From<PushRegistrationStatus> for MobilePushRegistrationStatus {
    /// Возвращает оболочке итог без адреса APNs и данных ключа.
    fn from(value: PushRegistrationStatus) -> Self {
        match value {
            PushRegistrationStatus::Registered(id) => Self::Registered {
                registration_id: id.to_string(),
            },
            PushRegistrationStatus::PermissionDenied => Self::PermissionDenied,
            PushRegistrationStatus::ServerDisabled
            | PushRegistrationStatus::ProviderUnavailable => Self::ServerDisabled,
        }
    }
}

/// Причина сбоя сверки без данных запроса и платформенных ошибок.
#[derive(uniffi::Error, Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobilePushRegistrationError {
    InvalidInput,      // Неверный адрес или идентификатор приложения.
    StaleSession,      // Точный владелец, проект или поколение уже изменились.
    Storage,           // Не удалось прочитать или изменить защищённое хранилище.
    Retryable,         // Сбой временный, можно передать событие повторно.
    Rejected,          // Сервер отклонил запрос или вернул неверное подтверждение.
    Closed,            // Профиль был закрыт до вызова.
    WorkerUnavailable, // Не удалось запустить сетевую операцию профиля.
}

impl fmt::Display for MobilePushRegistrationError {
    /// Выводит только название причины.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for MobilePushRegistrationError {}

impl From<PushRegistrationError> for MobilePushRegistrationError {
    /// Сохраняет категорию ошибки ядра.
    fn from(value: PushRegistrationError) -> Self {
        match value {
            PushRegistrationError::InvalidInput => Self::InvalidInput,
            PushRegistrationError::StaleSession => Self::StaleSession,
            PushRegistrationError::Storage => Self::Storage,
            PushRegistrationError::Retryable => Self::Retryable,
            PushRegistrationError::Rejected => Self::Rejected,
        }
    }
}

/// Выполняет сетевую операцию до конца, даже если Swift перестал ждать её результата.
pub(crate) async fn on_push_worker<T: Send + 'static>(
    operation: impl Future<Output = T> + Send + 'static,
) -> Option<T> {
    on_worker(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .map(|runtime| runtime.block_on(operation))
    })
    .await
    .flatten()
}

/// Снимает регистрации в фоне и оставляет отметки об отзыве при сбое запуска или сети.
pub(crate) fn finish_retirement(
    push: std::sync::Arc<workspace_core::push_registration::PushRegistration>,
    retirement: workspace_core::push_registration::PushRetirement,
) {
    let _ = std::thread::Builder::new()
        .name("push-retirement".into())
        .spawn(move || {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                runtime.block_on(push.finish_retirement(retirement));
            }
        });
}
