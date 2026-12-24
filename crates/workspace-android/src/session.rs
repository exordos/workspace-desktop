//! Передаёт Kotlin владельца, состояние и подписку на снимки Auth.

use std::pin::Pin;

use futures::{Stream, StreamExt};
use tokio::sync::{Mutex, watch};
use workspace_core::{
    auth::{Auth, AuthError, SessionSnapshot as CoreSnapshot, SessionStatus as CoreStatus},
    context::{AccountId, OwnerContext as CoreOwner},
};

/// Контекст аккаунта и проекта, который Android передаёт вместе с поколением.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct OwnerContext {
    pub account_id: String,      // Локальный идентификатор аккаунта.
    pub server: String,          // HTTPS-адрес Workspace.
    pub organization_id: String, // Идентификатор организации или её адрес при отсутствии ID.
    pub project_id: String,      // Выбранный проект.
    pub user_id: String,         // Пользователь на сервере.
}

impl From<CoreOwner> for OwnerContext {
    /// Переносит проверенный контекст из ядра в модель Kotlin.
    fn from(owner: CoreOwner) -> Self {
        Self {
            account_id: owner.account_id.0,
            server: owner.server,
            organization_id: owner.organization_id,
            project_id: owner.project_id,
            user_id: owner.user_id,
        }
    }
}

impl From<OwnerContext> for CoreOwner {
    /// Возвращает контекст для повторной проверки ядром.
    fn from(owner: OwnerContext) -> Self {
        Self {
            account_id: AccountId(owner.account_id),
            server: owner.server,
            organization_id: owner.organization_id,
            project_id: owner.project_id,
            user_id: owner.user_id,
        }
    }
}

/// Текущая доступность сессии из общего Auth.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum SessionStatus {
    Restoring,                // Ядро восстанавливает сохранённый вход.
    Active,                   // Вход подтверждён.
    TemporarilyUnavailable,   // Восстановление можно повторить.
    ReauthenticationRequired, // Пользователю нужно войти заново.
    SigningOut,               // Ядро завершает очистку данных входа.
}

/// Состояние одного входа для UI без данных авторизации.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct SessionSnapshot {
    pub owner: OwnerContext,   // Аккаунт, организация и проект.
    pub generation: u64,       // Поколение, которым надо подтвердить команды экрана.
    pub status: SessionStatus, // Текущее состояние входа.
    pub login: Option<String>, // Подпись входа, если сохранён логин.
}

impl From<CoreSnapshot> for SessionSnapshot {
    /// Переносит только поля, которые нужны оболочке.
    fn from(snapshot: CoreSnapshot) -> Self {
        let status = match snapshot.status {
            CoreStatus::Restoring => SessionStatus::Restoring,
            CoreStatus::Active => SessionStatus::Active,
            CoreStatus::TemporarilyUnavailable => SessionStatus::TemporarilyUnavailable,
            CoreStatus::ReauthenticationRequired => SessionStatus::ReauthenticationRequired,
            CoreStatus::SigningOut => SessionStatus::SigningOut,
        };
        Self {
            owner: snapshot.context.into(),
            generation: snapshot.generation.0,
            status,
            login: snapshot.login,
        }
    }
}

/// Категория ошибки профиля или команды для сохранённого входа.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum SessionError {
    #[error("Workspace profile storage is unavailable")]
    Storage, // Операция с аккаунтом или защищённой записью не удалась.
    #[error("Workspace profile worker is unavailable")]
    WorkerUnavailable, // Нельзя открыть или продолжить фоновую работу.
    #[error("Workspace session is unavailable")]
    SessionUnavailable, // Владелец или поколение уже недоступны для операции.
    #[error("Workspace session is temporarily unavailable")]
    TemporarilyUnavailable, // Временный сбой IAM. Доступен повтор.
    #[error("Workspace sign-out is pending")]
    LogoutPending, // Выход начался. Очистку нужно повторить.
    #[error("Workspace profile is closed")]
    Closed, // Профиль был закрыт.
}

impl From<AuthError> for SessionError {
    /// Передаёт категории Core без сетевого ответа или данных хранилища.
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Storage(_) => Self::Storage,
            AuthError::WorkerUnavailable => Self::WorkerUnavailable,
            AuthError::LogoutPending => Self::LogoutPending,
            AuthError::Iam(workspace_core::auth::IamError::Temporary) => {
                Self::TemporarilyUnavailable
            }
            _ => Self::SessionUnavailable,
        }
    }
}

/// Поток полных снимков Core.
type SessionStream = Pin<Box<dyn Stream<Item = Vec<CoreSnapshot>> + Send>>;

/// Подписка Kotlin на снимки одного локального профиля.
#[derive(uniffi::Object)]
pub struct SessionSubscription {
    stream: Mutex<Option<SessionStream>>, // None после закрытия или завершения Core.
    closed: watch::Sender<bool>,          // Разблокирует ожидающее чтение при закрытии.
}

impl SessionSubscription {
    /// Регистрирует поток, который сразу выдаёт текущее состояние Auth.
    pub(crate) fn new(auth: &Auth) -> Self {
        Self {
            stream: Mutex::new(Some(Box::pin(auth.subscribe()))),
            closed: watch::channel(false).0,
        }
    }
}

#[uniffi::export]
impl SessionSubscription {
    /// Ждёт полный снимок и возвращает None после закрытия подписки.
    pub async fn next(&self) -> Option<Vec<SessionSnapshot>> {
        let mut closed = self.closed.subscribe();
        let mut stream = self.stream.lock().await;
        let current = stream.as_mut()?;
        let reading = tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => None,
            reading = current.next() => reading,
        };
        if reading.is_none() {
            *stream = None;
        }
        reading.map(|snapshot| snapshot.into_iter().map(Into::into).collect())
    }

    /// Закрывает подписку и будит Kotlin, если он ждёт снимок.
    pub fn stop(&self) {
        self.closed.send_replace(true);
        if let Ok(mut stream) = self.stream.try_lock() {
            *stream = None;
        }
    }
}
