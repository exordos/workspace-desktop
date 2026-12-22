//! Собирает список действий для колокольчика и связывает его с разрешением macOS.

use gpui::{App, Context};

use super::Client;
use crate::{
    gpui_client::{
        platform_window::WindowPlatform,
        preferences::Preferences,
        ui::{Icon, Toast, ToastPosition, TopBarNotification, TopBarNotificationAction},
    },
    platform::notifications::NotificationPermission,
};

const PERMISSION_ID: &str = "desktop-permission";

/// Даёт оболочке текущий статус ОС и действия по запросу разрешения.
pub(super) struct NotificationPermissionActions {
    pub status: fn(&App) -> (Option<NotificationPermission>, bool), // Разрешение и ожидание ответа ОС.
    pub request: fn(&mut App),                                      // Запускает системный диалог.
    pub open_settings: fn(&App) -> bool, // Открывает настройки или сообщает об ошибке запуска.
}

impl Default for NotificationPermissionActions {
    /// Использует системный адаптер рабочего окна.
    fn default() -> Self {
        Self {
            status: WindowPlatform::notification_permission,
            request: WindowPlatform::request_notification_permission,
            open_settings: WindowPlatform::open_notification_settings,
        }
    }
}

/// Хранит состояние взаимодействия с разрешением в этом окне.
#[derive(Default)]
pub(super) struct NotificationInbox {
    pub permission: NotificationPermissionActions, // Вызовы системного адаптера.
    waiting_for_permission: bool,                  // Пользователь запросил разрешение из бокса.
    settings_failed: bool,                         // Открыть настройки автоматически не удалось.
}

impl Client {
    /// Передаёт шапке только действия, которые ещё ждут решения.
    pub(super) fn sync_notification_inbox(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let (status, requesting) = (self.notification_inbox.permission.status)(cx);
        let language = Preferences::read(cx).language;
        if self.notification_inbox.waiting_for_permission && !requesting {
            self.notification_inbox.waiting_for_permission = false;
            if status == Some(NotificationPermission::Enabled) {
                self.toasts.update(cx, |host, cx| {
                    host.notify(
                        crate::gpui_client::ui::NotificationSpec::Toast(Toast::new(
                            language.tr("desktop.notifications.permissionEnabled"),
                            ToastPosition::TopLeft,
                        )),
                        cx,
                    );
                });
            }
        }
        if status != Some(NotificationPermission::NeedsSettings) {
            self.notification_inbox.settings_failed = false;
        }

        let pending = self.shell.selected().is_some().then_some(status).flatten();
        let notification = match pending {
            Some(NotificationPermission::NeedsPermission) => Some((
                "desktop.notifications.permissionTitle",
                "desktop.notifications.permissionBody",
                if requesting {
                    "desktop.notifications.waitingForSystem"
                } else {
                    "desktop.notifications.permissionEnable"
                },
            )),
            Some(NotificationPermission::NeedsSettings) => Some((
                "desktop.notifications.disabledTitle",
                if self.notification_inbox.settings_failed {
                    "desktop.notifications.settingsPath"
                } else {
                    "desktop.notifications.settingsHint"
                },
                "desktop.notifications.openSettings",
            )),
            Some(NotificationPermission::Enabled) | None => None,
        };
        let items = notification
            .map(|(title, description, action)| TopBarNotification {
                id: PERMISSION_ID.into(),
                icon: Icon::Bell,
                title: language.tr(title).into(),
                description: language.tr(description).into(),
                action_label: language.tr(action).into(),
                action_disabled: requesting,
            })
            .into_iter()
            .collect();
        self.top_bar
            .update(cx, |bar, cx| bar.set_notifications(items, window, cx));
    }

    /// Сверяет текущий статус системы перед выполнением действия из списка.
    pub(super) fn activate_notification(
        &mut self,
        action: &TopBarNotificationAction,
        cx: &mut Context<Self>,
    ) {
        if action.0.as_ref() != PERMISSION_ID
            || !self.workspace_allowed(cx)
            || self.sign_in.is_some()
            || self.licenses.is_some()
            || self.shell.selected().is_none()
        {
            return;
        }
        let (status, requesting) = (self.notification_inbox.permission.status)(cx);
        if requesting {
            return;
        }
        match status {
            Some(NotificationPermission::NeedsPermission) => {
                self.notification_inbox.waiting_for_permission = true;
                (self.notification_inbox.permission.request)(cx);
            }
            Some(NotificationPermission::NeedsSettings) => {
                self.notification_inbox.settings_failed =
                    !(self.notification_inbox.permission.open_settings)(cx);
            }
            Some(NotificationPermission::Enabled) | None => {}
        }
        cx.notify();
    }
}
