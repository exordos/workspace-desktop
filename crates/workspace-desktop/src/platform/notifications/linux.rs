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
use futures::{
    channel::{mpsc, oneshot},
    future::BoxFuture,
};

use super::{NotificationClick, NotificationError};

/// Доставляет уведомления, если в пользовательской сессии есть D-Bus-служба.
pub(super) struct Center {
    commands: std_mpsc::Sender<Command>, // Команды передаются единственному владельцу D-Bus.
    alive: Arc<AtomicBool>, // Сбрасывается, если служба или цикл обработки завершились.
    clicks: Mutex<Option<mpsc::Receiver<NotificationClick>>>, // Поток кликов забирается один раз.
}

/// Возвращает результат команды из потока D-Bus.
type Response = oneshot::Sender<Result<(), NotificationError>>;

/// Передаёт показы и закрытия в один поток.
enum Command {
    Show(ShowCommand),        // Содержимое и цель новой версии баннера.
    Remove(String, Response), // Идентификатор группы и ответ на закрытие.
}

/// Содержит данные для запроса Notify.
struct ShowCommand {
    group: String,            // Идентификатор группы сообщений.
    title: String,            // Заголовок баннера.
    body: String,             // Текст баннера.
    click: NotificationClick, // Цель и поколение входа для будущего клика.
    response: Response,       // Итог D-Bus-вызова.
}

/// Хранит связь между группой, ID службы и целью уведомления.
#[derive(Default)]
struct TargetRegistry {
    groups: HashMap<String, u32>, // ID службы для каждой показанной группы.
    targets: HashMap<u32, (String, Option<NotificationClick>)>, // Группа и цель до первого клика.
}

impl TargetRegistry {
    /// Сохраняет ID, который служба вернула после показа или замены.
    fn register(&mut self, group: String, id: u32, click: NotificationClick) {
        if let Some(old) = self.groups.get(&group).copied() {
            self.targets.remove(&old);
        }
        self.close(id);
        self.groups.insert(group.clone(), id);
        self.targets.insert(id, (group, Some(click)));
    }

    /// Забирает цель по клику, сохраняя ID для последующего закрытия.
    fn invoke(&mut self, id: u32) -> Option<NotificationClick> {
        self.targets.get_mut(&id)?.1.take()
    }

    /// Отзывает цель прежней версии и сохраняет ID для замены или закрытия.
    fn revoke(&mut self, group: &str) -> Option<u32> {
        let id = self.groups.get(group).copied()?;
        if let Some((_, click)) = self.targets.get_mut(&id) {
            *click = None;
        }
        Some(id)
    }

    /// Удаляет запись, если служба закрыла уведомление.
    fn close(&mut self, id: u32) {
        if let Some((group, _)) = self.targets.remove(&id) {
            self.groups.remove(&group);
        }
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
        id: &str,
        title: &str,
        body: &str,
        click: NotificationClick,
    ) -> BoxFuture<'static, Result<(), NotificationError>> {
        self.request(|response| {
            Command::Show(ShowCommand {
                group: id.to_owned(),
                title: title.to_owned(),
                body: body.to_owned(),
                click,
                response,
            })
        })
    }

    /// Ставит закрытие указанной группы в очередь D-Bus.
    pub(super) fn remove(&self, id: &str) -> BoxFuture<'static, Result<(), NotificationError>> {
        self.request(|response| Command::Remove(id.to_owned(), response))
    }

    /// Передаёт запрос worker-у и возвращает его результат.
    fn request(
        &self,
        command: impl FnOnce(Response) -> Command,
    ) -> BoxFuture<'static, Result<(), NotificationError>> {
        if !self.is_available() {
            return Box::pin(async { Err(NotificationError::Unavailable) });
        }
        let (response, receiver) = oneshot::channel();
        let command = command(response);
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
    commands: std_mpsc::Receiver<Command>,
    targets: Arc<Mutex<TargetRegistry>>,
    alive: Arc<AtomicBool>,
) {
    loop {
        loop {
            match commands.try_recv() {
                Ok(Command::Show(command)) => send_notification(&connection, command, &targets),
                Ok(Command::Remove(group, response)) => {
                    let result = close_notification(&connection, &group, &targets);
                    let _ = response.send(result);
                }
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
fn fail_pending_commands(commands: &std_mpsc::Receiver<Command>) {
    while let Ok(command) = commands.try_recv() {
        let response = match command {
            Command::Show(command) => command.response,
            Command::Remove(_, response) => response,
        };
        let _ = response.send(Err(NotificationError::Unavailable));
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
    let replaces_id = targets
        .lock()
        .ok()
        .and_then(|mut items| items.revoke(&command.group))
        .unwrap_or_default();
    let actions = ["default", "Открыть"];
    let hints: HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>> = HashMap::new();
    let result: Result<(u32,), dbus::Error> = proxy.method_call(
        "org.freedesktop.Notifications",
        "Notify",
        (
            "Workspace Desktop",
            replaces_id,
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
                items.register(command.group, notification_id, command.click);
                Ok(())
            }
            Err(_) => Err(NotificationError::Unavailable),
        },
        Err(error) => Err(error),
    };
    let _ = command.response.send(result);
}

/// Убирает баннер по ID службы. Поздний сигнал клика больше не найдёт цель.
fn close_notification(
    connection: &Connection,
    group: &str,
    targets: &Mutex<TargetRegistry>,
) -> Result<(), NotificationError> {
    let Some(id) = targets
        .lock()
        .map_err(|_| NotificationError::Unavailable)?
        .revoke(group)
    else {
        return Ok(());
    };
    let result: Result<(), dbus::Error> = connection
        .with_proxy(
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            Duration::from_secs(5),
        )
        .method_call("org.freedesktop.Notifications", "CloseNotification", (id,));
    result.map_err(|error| NotificationError::System(error.to_string()))?;
    targets
        .lock()
        .map_err(|_| NotificationError::Unavailable)?
        .close(id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use workspace_core::{
        context::{AccountId, OwnerContext, SessionGeneration},
        notification_target::NotificationTarget,
        storage::HistoryScope,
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
                scope: HistoryScope {
                    stream_id: uuid::Uuid::nil(),
                    topic_id: None,
                },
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
        targets.register("group-41".into(), 41, click.clone());
        assert_eq!(targets.invoke(41), Some(click));
    }

    /// Игнорирует неизвестный ID и не выдаёт цель уже закрытого баннера.
    #[test]
    fn unknown_and_closed_ids_do_not_return_clicks() {
        let mut targets = TargetRegistry::default();
        assert!(targets.invoke(90).is_none());

        targets.register("group-91".into(), 91, sample_click());
        targets.close(91);
        assert!(targets.invoke(91).is_none());
    }

    /// Замена сохраняет цель другого баннера и очищает старый идентификатор службы.
    #[test]
    fn replacement_and_close_are_scoped_to_the_group() {
        let mut targets = TargetRegistry::default();
        let other_click = sample_click();
        let mut latest = sample_click();
        latest.target.message_id = "latest".into();

        targets.register("group".into(), 41, sample_click());
        targets.register("other-group".into(), 42, other_click.clone());
        assert_eq!(targets.revoke("group"), Some(41));
        assert!(targets.invoke(41).is_none());
        targets.register("group".into(), 43, latest.clone());

        assert_eq!(targets.groups.get("group"), Some(&43));
        assert!(targets.invoke(41).is_none());
        assert_eq!(targets.invoke(43), Some(latest));
        targets.close(43);
        assert!(!targets.groups.contains_key("group"));
        assert_eq!(targets.invoke(42), Some(other_click));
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
