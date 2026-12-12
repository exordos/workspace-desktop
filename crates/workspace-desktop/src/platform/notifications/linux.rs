//! Показывает баннеры через пользовательскую D-Bus-сессию и возвращает клики оболочке.
//! Один worker владеет соединением и последовательно связывает ID уведомления с его целью.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc as std_mpsc,
    },
    thread,
    time::Duration,
};

use dbus::{blocking::Connection, message::MatchRule};
use futures::{channel::mpsc, future::BoxFuture};

use super::{NotificationClick, NotificationError};

/// Доставляет уведомления, если в пользовательской сессии есть D-Bus-служба.
pub(super) struct Center {
    commands: std_mpsc::Sender<ShowCommand>, // Команды передаются единственному владельцу D-Bus.
    alive: Arc<AtomicBool>, // Сбрасывается, если служба или цикл обработки завершились.
    clicks: Mutex<Option<mpsc::Receiver<NotificationClick>>>, // Поток кликов забирается один раз.
}

/// Передаёт worker-у содержимое баннера, исходную цель и ответ вызывающему коду.
struct ShowCommand {
    title: String,            // Заголовок баннера.
    body: String,             // Текст баннера.
    click: NotificationClick, // Цель и поколение входа для будущего клика.
    response: futures::channel::oneshot::Sender<Result<(), NotificationError>>, // Итог D-Bus-вызова.
}

/// Хранит связь между ID службы и целью уведомления.
#[derive(Default)]
struct TargetRegistry {
    targets: HashMap<u32, NotificationClick>, // Цели уведомлений, которые уже вернул Notify.
}

impl TargetRegistry {
    /// Сохраняет цель после того, как Notify вернул её ID.
    fn register(&mut self, id: u32, click: NotificationClick) {
        self.targets.insert(id, click);
    }

    /// Забирает цель по клику; неизвестный ID игнорируется.
    fn invoke(&mut self, id: u32) -> Option<NotificationClick> {
        self.targets.remove(&id)
    }

    /// Удаляет запись, если служба закрыла уведомление без клика.
    fn close(&mut self, id: u32) {
        self.targets.remove(&id);
    }
}

impl Center {
    /// Подключается к D-Bus, проверяет службу и запускает единственный цикл соединения.
    pub(super) fn new() -> Option<Self> {
        let connection = Connection::new_session().ok()?;
        // D-Bus-сессия может работать без службы уведомлений; проверяем её до статуса Enabled.
        let server_info: Result<(String, String, String, String), dbus::Error> = connection
            .with_proxy(
                "org.freedesktop.Notifications",
                "/org/freedesktop/Notifications",
                Duration::from_secs(2),
            )
            .method_call("org.freedesktop.Notifications", "GetServerInformation", ());
        server_info.ok()?;

        let targets = Arc::new(Mutex::new(TargetRegistry::default()));
        let (click_sender, click_receiver) = mpsc::channel(32);
        let action_clicks = click_sender.clone();
        let action_targets = Arc::clone(&targets);
        connection
            .add_match(
                MatchRule::new_signal("org.freedesktop.Notifications", "ActionInvoked"),
                move |(id, action): (u32, String), _, _| {
                    if action == "default" || action == "open" {
                        if let Some(click) = action_targets
                            .lock()
                            .ok()
                            .and_then(|mut items| items.invoke(id))
                        {
                            let _ = action_clicks.clone().try_send(click);
                        }
                    }
                    true
                },
            )
            .ok()?;
        let closed_targets = Arc::clone(&targets);
        connection
            .add_match(
                MatchRule::new_signal("org.freedesktop.Notifications", "NotificationClosed"),
                move |(id, _reason): (u32, u32), _, _| {
                    if let Ok(mut items) = closed_targets.lock() {
                        items.close(id);
                    }
                    true
                },
            )
            .ok()?;

        let (command_sender, command_receiver) = std_mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let worker_alive = Arc::clone(&alive);
        thread::Builder::new()
            .name("workspace-notifications-dbus".into())
            .spawn(move || {
                run_worker(connection, command_receiver, targets, worker_alive);
            })
            .ok()?;

        Some(Self {
            commands: command_sender,
            alive,
            clicks: Mutex::new(Some(click_receiver)),
        })
    }

    /// Показывает, работает ли D-Bus worker.
    pub(super) fn is_available(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Передаёт оболочке поток действий пользователя по баннеру.
    pub(super) fn take_clicks(&self) -> Option<mpsc::Receiver<NotificationClick>> {
        self.clicks.lock().ok()?.take()
    }

    /// Ставит запрос на показ в очередь единственного владельца соединения.
    pub(super) fn show(
        &self,
        _id: &str,
        title: &str,
        body: &str,
        click: NotificationClick,
    ) -> BoxFuture<'static, Result<(), NotificationError>> {
        if !self.is_available() {
            return Box::pin(async { Err(NotificationError::Unavailable) });
        }

        let (response, receiver) = futures::channel::oneshot::channel();
        let command = ShowCommand {
            title: title.to_owned(),
            body: body.to_owned(),
            click,
            response,
        };
        if self.commands.send(command).is_err() {
            self.alive.store(false, Ordering::Release);
            return Box::pin(async { Err(NotificationError::Unavailable) });
        }

        Box::pin(async move {
            receiver
                .await
                .unwrap_or(Err(NotificationError::Unavailable))
        })
    }
}

/// Обрабатывает команды и сигналы по очереди, не деля соединение между потоками.
fn run_worker(
    connection: Connection,
    commands: std_mpsc::Receiver<ShowCommand>,
    targets: Arc<Mutex<TargetRegistry>>,
    alive: Arc<AtomicBool>,
) {
    loop {
        loop {
            match commands.try_recv() {
                Ok(command) => send_notification(&connection, command, &targets),
                Err(std_mpsc::TryRecvError::Disconnected) => {
                    alive.store(false, Ordering::Release);
                    fail_pending_commands(&commands);
                    return;
                }
                Err(std_mpsc::TryRecvError::Empty) => break,
            }
        }

        if connection.process(Duration::from_millis(100)).is_err() {
            break;
        }
    }

    alive.store(false, Ordering::Release);
    fail_pending_commands(&commands);
}

/// Возвращает `Unavailable` всем показам, которые worker уже не сможет отправить.
fn fail_pending_commands(commands: &std_mpsc::Receiver<ShowCommand>) {
    while let Ok(command) = commands.try_recv() {
        let _ = command.response.send(Err(NotificationError::Unavailable));
    }
}

/// Отправляет баннер, после чего связывает возвращённый ID с его точной целью.
fn send_notification(
    connection: &Connection,
    command: ShowCommand,
    targets: &Mutex<TargetRegistry>,
) {
    let proxy = connection.with_proxy(
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        Duration::from_secs(5),
    );
    let actions = ["default", "Открыть"];
    let hints: HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>> = HashMap::new();
    let result: Result<(u32,), dbus::Error> = proxy.method_call(
        "org.freedesktop.Notifications",
        "Notify",
        (
            "Workspace Desktop",
            0u32,
            "",
            command.title,
            command.body,
            actions.as_slice(),
            hints,
            -1i32,
        ),
    );
    let result = result.map_err(|error| NotificationError::System(error.to_string()));
    let result = match result {
        Ok((notification_id,)) => match targets.lock() {
            Ok(mut items) => {
                items.register(notification_id, command.click);
                Ok(())
            }
            Err(_) => Err(NotificationError::Unavailable),
        },
        Err(error) => Err(error),
    };
    let _ = command.response.send(result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use workspace_core::{
        context::{AccountId, OwnerContext, SessionGeneration},
        notification_target::NotificationTarget,
    };

    /// Строит цель с уникальными значениями для теста маршрутизации.
    fn sample_click() -> NotificationClick {
        NotificationClick {
            target: NotificationTarget {
                context: OwnerContext {
                    account_id: AccountId("account".into()),
                    server: "https://workspace.example.test".into(),
                    organization_id: "organization".into(),
                    project_id: "project".into(),
                    user_id: "user".into(),
                },
                conversation_id: "conversation".into(),
                message_id: "message".into(),
            },
            generation: SessionGeneration(7),
        }
    }

    /// Возвращает цель для клика после регистрации ID из ответа Notify.
    #[test]
    fn action_after_target_registration_returns_exact_click() {
        let mut targets = TargetRegistry::default();
        let click = sample_click();
        targets.register(41, click.clone());
        assert_eq!(targets.invoke(41), Some(click));
    }

    /// Игнорирует неизвестный ID и не выдаёт цель уже закрытого баннера.
    #[test]
    fn unknown_and_closed_ids_do_not_return_clicks() {
        let mut targets = TargetRegistry::default();
        assert!(targets.invoke(90).is_none());

        targets.register(91, sample_click());
        targets.close(91);
        assert!(targets.invoke(91).is_none());
    }

    /// Отражает остановку worker-а в общем статусе разрешений адаптера.
    #[test]
    fn permission_is_unavailable_after_worker_exit() {
        let (commands, _pending_commands) = std_mpsc::channel();
        let (_click_sender, click_receiver) = mpsc::channel(1);
        let center = Center {
            commands,
            alive: Arc::new(AtomicBool::new(false)),
            clicks: Mutex::new(Some(click_receiver)),
        };
        let notifications = super::super::Notifications {
            linux: Some(center),
        };

        let permission = futures::executor::block_on(notifications.permission());
        assert_eq!(
            permission,
            Err(NotificationError::Unavailable),
            "завершившийся worker не должен оставлять разрешение Enabled"
        );
    }
}
