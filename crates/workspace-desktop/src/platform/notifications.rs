//! Даёт оболочке общий способ проверить разрешение, отправить баннер и получить клик по нему.

use std::fmt;
use std::future::Future;

use futures::channel::mpsc;
use workspace_core::context::SessionGeneration;
use workspace_core::notification_target::NotificationTarget;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(any(target_os = "windows", test))]
#[path = "notifications/windows/toast.rs"]
mod windows_toast;

/// Системные настройки, от которых зависит показ баннера.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotificationPermission {
    NeedsPermission, // Пользователь ещё не отвечал на запрос macOS.
    NeedsSettings,   // ОС не показывает баннеры при текущих настройках.
    Enabled,         // ОС разрешает показывать баннеры.
}

/// Ошибка системной операции, независимой от синхронизации чатов.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotificationError {
    /// У процесса нет доступа к центру уведомлений на этой платформе.
    Unavailable,
    /// Системные настройки запрещают уведомления приложения.
    PermissionDenied,
    /// Система вернула ошибку при проверке разрешения или отправке запроса.
    System(String), // Текст ошибки от платформы.
}

impl fmt::Display for NotificationError {
    /// Даёт оболочке короткое описание причины.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => formatter.write_str("Системные уведомления недоступны"),
            #[cfg(not(target_os = "windows"))]
            Self::PermissionDenied => {
                formatter.write_str("Уведомления отключены в настройках macOS")
            }
            #[cfg(target_os = "windows")]
            Self::PermissionDenied => {
                formatter.write_str("Уведомления отключены в настройках Windows")
            }
            Self::System(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for NotificationError {}

/// Цель нажатого баннера и номер входа, для которого он был показан.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotificationClick {
    pub target: NotificationTarget, // Аккаунт, проект, разговор и сообщение из исходного события.
    pub generation: SessionGeneration, // Номер входа, чтобы отсеять баннеры завершённой сессии.
}

/// Системный адаптер, который оболочка хранит на протяжении работы окна.
#[derive(Default)]
pub struct Notifications {
    #[cfg(target_os = "macos")]
    macos: Option<macos::Center>, // Есть при запуске из приложения с идентификатором macOS.
    #[cfg(target_os = "linux")]
    linux: Option<linux::Center>, // Есть, если доступна пользовательская D-Bus-сессия.
    #[cfg(target_os = "windows")]
    windows: Option<windows::Center>, // Есть, если адаптер системных уведомлений запустился.
}

impl Notifications {
    /// Подключает центр уведомлений. Вызывать в главном потоке приложения.
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            macos: macos::Center::new(),
            #[cfg(target_os = "linux")]
            linux: linux::Center::new(),
            #[cfg(target_os = "windows")]
            windows: windows::Center::new(),
        }
    }

    /// Один раз передаёт оболочке поток кликов. Центр может принять клик до подписки.
    pub fn take_clicks(&self) -> Option<mpsc::Receiver<NotificationClick>> {
        #[cfg(target_os = "macos")]
        return self.macos.as_ref()?.take_clicks();
        #[cfg(target_os = "linux")]
        return self.linux.as_ref()?.take_clicks();
        #[cfg(target_os = "windows")]
        return self.windows.as_ref()?.take_clicks();
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        None
    }

    /// Передаёт оболочке нажатия на системный баннер обновления.
    #[cfg(target_os = "macos")]
    pub fn take_update_clicks(&self) -> Option<mpsc::Receiver<String>> {
        self.macos.as_ref()?.take_update_clicks()
    }

    /// Показывает обновление без привязки к сообщению или аккаунту.
    #[cfg(target_os = "macos")]
    pub fn show_update(
        &self,
        tag: &str,
        title: &str,
        body: &str,
    ) -> Option<impl Future<Output = Result<(), NotificationError>> + Send + 'static> {
        Some(self.macos.as_ref()?.show_update(tag, title, body))
    }

    /// Получает настройки ОС без системного диалога.
    pub fn permission(
        &self,
    ) -> impl Future<Output = Result<NotificationPermission, NotificationError>> + Send + 'static
    {
        #[cfg(target_os = "macos")]
        let settings = self.macos.as_ref().map(macos::Center::permission);
        #[cfg(target_os = "linux")]
        let available = self.linux.as_ref().is_some_and(linux::Center::is_available);
        #[cfg(target_os = "windows")]
        let settings = self.windows.as_ref().map(windows::Center::permission);

        async move {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if let Some(settings) = settings {
                return settings.await;
            }
            #[cfg(target_os = "linux")]
            if available {
                return Ok(NotificationPermission::Enabled);
            }
            Err(NotificationError::Unavailable)
        }
    }

    /// Вызывает системный запрос после явного действия пользователя.
    pub fn request_permission(
        &self,
    ) -> impl Future<Output = Result<(), NotificationError>> + Send + 'static {
        #[cfg(target_os = "macos")]
        let authorization = self.macos.as_ref().map(macos::Center::request_permission);

        async move {
            #[cfg(target_os = "macos")]
            if let Some(authorization) = authorization {
                return authorization.await;
            }
            Err(NotificationError::Unavailable)
        }
    }

    /// Открывает системный раздел уведомлений и сообщает, приняла ли macOS ссылку.
    pub fn open_settings(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.macos.is_some() && macos::open_settings();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// Показывает или заменяет уведомление с идентификатором группы. Успех означает, что ОС приняла запрос.
    pub fn show(
        &self,
        id: &str,
        title: &str,
        body: &str,
        target: &NotificationTarget,
        generation: SessionGeneration,
    ) -> impl Future<Output = Result<(), NotificationError>> + Send + 'static {
        #[cfg(target_os = "macos")]
        let delivery = self.macos.as_ref().map(|center| {
            center.show(
                id,
                title,
                body,
                NotificationClick {
                    target: target.clone(),
                    generation,
                },
            )
        });
        #[cfg(target_os = "linux")]
        let delivery = self.linux.as_ref().map(|center| {
            center.show(
                id,
                title,
                body,
                NotificationClick {
                    target: target.clone(),
                    generation,
                },
            )
        });
        #[cfg(target_os = "windows")]
        let delivery = self.windows.as_ref().map(|center| {
            center.show(
                id,
                title,
                body,
                NotificationClick {
                    target: target.clone(),
                    generation,
                },
            )
        });
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let _ = (id, title, body, target, generation);

        async move {
            #[cfg(target_os = "macos")]
            if let Some(delivery) = delivery {
                return delivery.await;
            }
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            if let Some(delivery) = delivery {
                return delivery.await;
            }
            Err(NotificationError::Unavailable)
        }
    }
    /// Убирает только указанный баннер о сообщениях из очереди и центра уведомлений.
    pub fn remove(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<(), NotificationError>> + Send + 'static + use<> {
        #[cfg(target_os = "macos")]
        let removal = self.macos.as_ref().map(|center| center.remove(id));
        #[cfg(target_os = "linux")]
        let removal = self.linux.as_ref().map(|center| center.remove(id));
        #[cfg(target_os = "windows")]
        let removal = self.windows.as_ref().map(|center| center.remove(id));
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let _ = id;

        async move {
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            if let Some(removal) = removal {
                return removal.await;
            }
            Err(NotificationError::Unavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;
    use workspace_core::{
        context::{AccountId, OwnerContext},
        storage::HistoryScope,
    };

    use super::*;

    /// Показывает, что недоступность центра одинаково завершает запросы показа и снятия.
    #[test]
    fn unavailable_notification_center_returns_errors_for_show_and_remove() {
        let adapter = Notifications::default();
        let target = NotificationTarget {
            context: OwnerContext {
                account_id: AccountId("account".into()),
                server: "https://workspace.test".into(),
                organization_id: "organization".into(),
                project_id: "project".into(),
                user_id: "user".into(),
            },
            scope: HistoryScope {
                stream_id: Uuid::from_u128(1),
                topic_id: None,
            },
            message_id: Uuid::from_u128(2).to_string(),
        };
        assert_eq!(
            futures::executor::block_on(adapter.show(
                "group",
                "Новое сообщение",
                "Тестовый аккаунт",
                &target,
                SessionGeneration(1)
            )),
            Err(NotificationError::Unavailable)
        );
        assert_eq!(
            futures::executor::block_on(adapter.remove("group")),
            Err(NotificationError::Unavailable)
        );
    }
}
