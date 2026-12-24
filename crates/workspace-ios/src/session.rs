//! Передаёт мобильной оболочке состояния сессий без данных авторизации.
//! Сначала описаны снимки состояний, затем чтение и остановка подписки.

use std::{
    fmt,
    future::poll_fn,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake, Waker},
};

use futures::{Stream, lock::Mutex as AsyncMutex, task::AtomicWaker};
use workspace_core::auth::{
    Auth, AuthError, SessionSnapshot as CoreSnapshot, SessionStatus as CoreStatus,
};

use crate::login::OwnerContext;

/// Текущее состояние сессии из общего ядра.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Restoring,                // Ядро восстанавливает сохранённую сессию.
    Active,                   // Сессия готова к работе.
    TemporarilyUnavailable,   // Восстановление можно повторить.
    ReauthenticationRequired, // Пользователю нужно заново войти.
    SigningOut,               // Ядро очищает данные сессии.
}

/// Состояние аккаунта для экрана и проверки актуальности работы.
#[derive(uniffi::Record, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub owner: OwnerContext,   // Владелец и проект сессии.
    pub status: SessionStatus, // Текущее состояние сессии.
    pub generation: u64,       // Номер поколения для отсечения работы старой сессии.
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
            status,
            generation: snapshot.generation.0,
        }
    }
}

/// Причина сбоя запуска, восстановления или выхода без деталей хранилища и IAM.
#[derive(uniffi::Error, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    Storage,            // Хранилище аккаунтов или секретов недоступно.
    WorkerUnavailable,  // Не удалось выполнить операцию в фоновом потоке.
    SessionUnavailable, // Владелец или поколение сессии уже изменились.
    LogoutPending,      // Выход начат. Очистку надо повторить по свежему снимку.
    Closed,             // Оболочка закрыла авторизацию.
}

impl fmt::Display for SessionError {
    /// Показывает только название причины.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for SessionError {}

impl From<AuthError> for SessionError {
    /// Сохраняет различие между устаревшей сессией, ошибкой хранилища и незавершённым выходом.
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Storage(_) => Self::Storage,
            AuthError::WorkerUnavailable => Self::WorkerUnavailable,
            AuthError::LogoutPending => Self::LogoutPending,
            AuthError::SessionUnavailable
            | AuthError::AttemptUnavailable
            | AuthError::RecoveryOwnerMismatch
            | AuthError::ReauthenticationRequired
            | AuthError::UnknownProject
            | AuthError::Iam(_) => Self::SessionUnavailable,
        }
    }
}

/// Поток полных снимков из существующей подписки Auth.
pub(crate) type SessionStream = Pin<Box<dyn Stream<Item = Vec<CoreSnapshot>> + Send>>;

/// Передаёт пробуждения от ядра. При закрытии связь с задачей Swift можно сразу разорвать.
#[derive(Default)]
struct WakeRelay(AtomicWaker); // Задача, ожидающая следующий снимок.

impl Wake for WakeRelay {
    /// Передаёт уведомление ожидающей задаче, если подписка ещё открыта.
    fn wake(self: Arc<Self>) {
        self.0.wake();
    }
}

/// Подписка на снимки Auth, которую оболочка закрывает при уходе с маршрута.
#[derive(uniffi::Object)]
pub struct SessionSubscription {
    reader: AsyncMutex<()>, // Разрешает только одному вызову next читать поток.
    stream: Mutex<Option<SessionStream>>, // None после закрытия или завершения потока.
    relay: Arc<WakeRelay>,  // Ядро может удерживать этот объект после закрытия.
}

impl SessionSubscription {
    /// Регистрирует поток снимков у переданного Auth.
    pub(crate) fn subscribe(auth: &Auth) -> Self {
        Self {
            reader: AsyncMutex::new(()),
            stream: Mutex::new(Some(Box::pin(auth.subscribe()))),
            relay: Arc::default(),
        }
    }
}

#[uniffi::export]
impl SessionSubscription {
    /// Ждёт полный снимок без блокировки потока Swift. Быстрые изменения могут объединяться.
    /// Возвращает None, когда подписка закрыта. Вызывайте из одного цикла чтения.
    pub async fn next(&self) -> Option<Vec<SessionSnapshot>> {
        let _reader = self.reader.lock().await;
        let stream_waker = Waker::from(self.relay.clone());
        let snapshot = poll_fn(|context| {
            self.relay.0.register(context.waker());
            let result = {
                let mut stream = self.stream.lock().unwrap();
                let result = stream.as_mut().map_or(Poll::Ready(None), |stream| {
                    stream
                        .as_mut()
                        .poll_next(&mut Context::from_waker(&stream_waker))
                });
                if matches!(result, Poll::Ready(None)) {
                    *stream = None;
                }
                result
            };
            if result.is_ready() {
                self.relay.0.take();
            }
            result
        })
        .await?;
        Some(snapshot.into_iter().map(Into::into).collect())
    }

    /// Освобождает приёмник и завершает ожидающее чтение. Повторный вызов безопасен.
    pub fn close(&self) {
        let stream = self.stream.lock().unwrap().take();
        let waiting = self.relay.0.take();
        drop(stream);
        if let Some(waiting) = waiting {
            waiting.wake();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
