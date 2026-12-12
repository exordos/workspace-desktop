//! Показывает системные баннеры Windows и возвращает клики работающей оболочке.
//! Центр передаёт команды фоновому потоку, который владеет объектами и подписками WinRT.

use std::{
    sync::{Arc, Mutex, Weak, mpsc as std_mpsc},
    thread,
};

use futures::{
    channel::{mpsc, oneshot},
    future::BoxFuture,
};
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{
        NotificationSetting, ToastDismissalReason, ToastDismissedEventArgs, ToastFailedEventArgs,
        ToastNotification, ToastNotificationManager, ToastNotifier,
    },
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::{HSTRING, IInspectable},
};

use super::{
    NotificationClick, NotificationError, NotificationPermission,
    windows_toast::{PendingToasts, toast_xml},
};

/// Совпадает с System.AppUserModel.ID ярлыка, который устанавливает MSI.
const APP_USER_MODEL_ID: &str = "Exordos.WorkspaceDesktop";
const MESSAGE_GROUP: &str = "messages";

/// Хранит подключение к фоновому потоку и отдаёт оболочке канал кликов.
pub(super) struct Center {
    commands: Arc<std_mpsc::Sender<Command>>, // Единственный владелец канала команд.
    clicks: Mutex<Option<mpsc::Receiver<NotificationClick>>>, // Оболочка забирает поток один раз.
}

/// Возвращает оболочке итог команды, выполненной на фоновом потоке.
type Response<T> = oneshot::Sender<Result<T, NotificationError>>;

/// Передаёт команды оболочки и события WinRT в одну очередь.
enum Command {
    Permission(Response<NotificationPermission>), // Ответ на запрос системных настроек.
    Show(ShowCommand),                            // Новый баннер и его цель.
    Remove(String, Response<()>),                 // Идентификатор группы и ответ на закрытие.
    Activated(String, u64),                       // Внутренний номер нажатого баннера.
    Dismissed(String, u64),                       // Внутренний номер закрытого баннера.
    Failed(String, u64, NotificationError),       // Внутренний номер и ошибка позднего отказа.
}

/// Содержит всё, что нужно потоку WinRT для показа одного баннера.
struct ShowCommand {
    group: String,            // Идентификатор группы сообщений.
    title: String,            // Заголовок баннера.
    body: String,             // Текст баннера.
    click: NotificationClick, // Цель и поколение входа.
    response: Response<()>,   // Итог запроса на показ.
}

impl Center {
    /// Запускает фоновый поток WinRT без ожидания инициализации из UI.
    pub(super) fn new() -> Option<Self> {
        let (sender, commands) = std_mpsc::channel();
        let commands_sender = Arc::new(sender);
        let events = Arc::downgrade(&commands_sender);
        let (click_sender, clicks) = mpsc::channel(32);
        thread::Builder::new()
            .name("workspace-notifications-winrt".into())
            .spawn(move || {
                if let Err(error) = run_worker(commands, events, click_sender) {
                    log::warn!("Не удалось запустить центр уведомлений Windows: {error}");
                }
            })
            .ok()?;
        Some(Self {
            commands: commands_sender,
            clicks: Mutex::new(Some(clicks)),
        })
    }

    /// Отдаёт оболочке канал кликов, в котором уже могут быть события.
    pub(super) fn take_clicks(&self) -> Option<mpsc::Receiver<NotificationClick>> {
        self.clicks.lock().ok()?.take()
    }

    /// Запрашивает состояние системных уведомлений без открытия настроек.
    pub(super) fn permission(
        &self,
    ) -> BoxFuture<'static, Result<NotificationPermission, NotificationError>> {
        self.request(Command::Permission)
    }

    /// Ставит баннер в очередь и асинхронно возвращает результат отправки.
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

    /// Передаёт запрос на закрытие баннера и очистку записи Windows.
    pub(super) fn remove(&self, id: &str) -> BoxFuture<'static, Result<(), NotificationError>> {
        self.request(|response| Command::Remove(id.to_owned(), response))
    }

    /// Возвращает недоступность центра, если поток закрылся до ответа.
    fn request<T: Send + 'static>(
        &self,
        command: impl FnOnce(Response<T>) -> Command,
    ) -> BoxFuture<'static, Result<T, NotificationError>> {
        let (response, receiver) = oneshot::channel();
        if self.commands.send(command(response)).is_err() {
            return Box::pin(async { Err(NotificationError::Unavailable) });
        }
        Box::pin(async move {
            receiver
                .await
                .unwrap_or(Err(NotificationError::Unavailable))
        })
    }
}

/// Освобождает контекст WinRT на том же фоновом потоке, где он создан.
struct Apartment;

impl Apartment {
    /// Включает многопоточный режим WinRT на выделенном потоке.
    fn initialize() -> Result<Self, NotificationError> {
        // Поток создан только для адаптера, а пока объект жив, поток не меняется.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(system_error)?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    /// Уравновешивает успешную инициализацию на текущем потоке.
    fn drop(&mut self) {
        // К этому моменту поток уже снял свои подписки и освободил объекты WinRT.
        unsafe { RoUninitialize() };
    }
}

/// Выполняет все операции с баннерами последовательно и без ожидания из UI.
fn run_worker(
    commands: std_mpsc::Receiver<Command>,
    events: Weak<std_mpsc::Sender<Command>>,
    mut clicks: mpsc::Sender<NotificationClick>,
) -> Result<(), NotificationError> {
    let _apartment = Apartment::initialize()?;
    let mut pending = PendingToasts::new();
    let mut next_id = 0;
    for command in commands {
        match command {
            Command::Permission(response) => {
                let result = enabled_notifier().map(|_| NotificationPermission::Enabled);
                let _ = response.send(result);
            }
            Command::Show(command) => {
                next_id += 1;
                deliver(command, next_id, &events, &mut pending);
            }
            Command::Remove(group, response) => {
                let _ = response.send(remove_group(&mut pending, &group));
            }
            Command::Activated(group, id) => {
                if let Some(click) = pending.take_click(&group, id)
                    && let Err(error) = clicks.try_send(click)
                    && error.is_full()
                {
                    log::warn!("Очередь кликов по уведомлениям Windows заполнена");
                }
            }
            Command::Dismissed(group, id) => {
                pending.finish(&group, id);
            }
            Command::Failed(group, id, error) => {
                pending.finish(&group, id);
                log::warn!("Windows отклонила отправленное уведомление: {error}");
            }
        }
    }
    Ok(())
}

/// Проверяет, разрешает ли Windows показывать баннеры для ярлыка приложения.
fn enabled_notifier() -> Result<ToastNotifier, NotificationError> {
    let notifier = notifier()?;
    if notifier.Setting().map_err(system_error)? != NotificationSetting::Enabled {
        return Err(NotificationError::PermissionDenied);
    }
    Ok(notifier)
}

/// Выбирает системный центр по идентификатору ярлыка, в том числе для удаления.
fn notifier() -> Result<ToastNotifier, NotificationError> {
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_USER_MODEL_ID))
        .map_err(system_error)
}

/// Убирает видимый баннер и его точную запись из центра уведомлений.
fn remove_group(
    pending: &mut PendingToasts<ToastSubscriptions>,
    group: &str,
) -> Result<(), NotificationError> {
    let Some(entry) = pending.revoke(group) else {
        return Ok(());
    };
    let hide = match &entry.resource {
        Some(resource) => {
            notifier().and_then(|notifier| notifier.Hide(&resource.toast).map_err(system_error))
        }
        None => Ok(()),
    };
    let clear = ToastNotificationManager::History()
        .and_then(|history| {
            history.RemoveGroupedTagWithId(
                &HSTRING::from(&entry.tag),
                &HSTRING::from(MESSAGE_GROUP),
                &HSTRING::from(APP_USER_MODEL_ID),
            )
        })
        .map_err(system_error);
    if clear.is_ok() && hide.is_ok() {
        pending.remove(group);
    }
    clear.and(hide)
}

/// Показывает подписанный баннер и сообщает результат вызова Show.
fn deliver(
    command: ShowCommand,
    id: u64,
    events: &Weak<std_mpsc::Sender<Command>>,
    pending: &mut PendingToasts<ToastSubscriptions>,
) {
    // Отзываем старую цель даже при отказе Windows показать её замену.
    let previous = pending.revoke(&command.group).and_then(|entry| {
        entry
            .resource
            .as_ref()
            .map(|resource| resource.toast.clone())
    });
    let result = (|| {
        let notifier = enabled_notifier()?;
        let xml = XmlDocument::new().map_err(system_error)?;
        xml.LoadXml(&HSTRING::from(toast_xml(&command.title, &command.body)))
            .map_err(system_error)?;
        let toast = ToastNotification::CreateToastNotification(&xml).map_err(system_error)?;
        let tag = pending.tag(&command.group);
        toast.SetTag(&HSTRING::from(&tag)).map_err(system_error)?;
        toast
            .SetGroup(&HSTRING::from(MESSAGE_GROUP))
            .map_err(system_error)?;
        let subscriptions = ToastSubscriptions::subscribe(toast, &command.group, id, events)
            .map_err(system_error)?;
        // Скрываем текущий баннер, а новый Show заменяет запись с тем же тегом в центре.
        if let Some(old) = previous
            && let Err(error) = notifier.Hide(&old)
        {
            log::debug!("Windows не скрыла предыдущую версию баннера: {error}");
        }
        // События из Show идут в очередь и будут прочитаны после сохранения цели.
        notifier.Show(&subscriptions.toast).map_err(system_error)?;
        pending.replace(command.group, tag, id, command.click, subscriptions);
        Ok(())
    })();
    let _ = command.response.send(result);
}

/// Удерживает баннер и снимает даже частично созданный набор подписок.
struct ToastSubscriptions {
    toast: ToastNotification, // Объект, на котором Windows вызывает обработчики.
    activated: Option<i64>,   // Токен клика, если подписка создана.
    dismissed: Option<i64>,   // Токен закрытия, если подписка создана.
    failed: Option<i64>,      // Токен отказа, если подписка создана.
}

impl ToastSubscriptions {
    /// Регистрирует обработчики до показа баннера и ставит события в очередь.
    fn subscribe(
        toast: ToastNotification,
        group: &str,
        id: u64,
        events: &Weak<std_mpsc::Sender<Command>>,
    ) -> windows::core::Result<Self> {
        let mut subscriptions = Self {
            toast,
            activated: None,
            dismissed: None,
            failed: None,
        };
        let activation_events = events.clone();
        let activation_group = group.to_owned();
        let activated = TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, _| {
            send_event(
                &activation_events,
                Command::Activated(activation_group.clone(), id),
            );
            Ok(())
        });
        subscriptions.activated = Some(subscriptions.toast.Activated(&activated)?);
        let dismissal_events = events.clone();
        let dismissal_group = group.to_owned();
        let dismissed =
            TypedEventHandler::<ToastNotification, ToastDismissedEventArgs>::new(move |_, args| {
                // Истечение показа оставляет кликабельную запись в центре уведомлений.
                if args
                    .ok()
                    .and_then(|args| args.Reason())
                    .is_ok_and(|reason| reason != ToastDismissalReason::TimedOut)
                {
                    send_event(
                        &dismissal_events,
                        Command::Dismissed(dismissal_group.clone(), id),
                    );
                }
                Ok(())
            });
        subscriptions.dismissed = Some(subscriptions.toast.Dismissed(&dismissed)?);
        let failure_events = events.clone();
        let failure_group = group.to_owned();
        let failed =
            TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(move |_, args| {
                let error = match args.ok().and_then(|args| args.ErrorCode()) {
                    Ok(code) => NotificationError::System(format!("WinRT HRESULT {code}")),
                    Err(error) => system_error(error),
                };
                send_event(
                    &failure_events,
                    Command::Failed(failure_group.clone(), id, error),
                );
                Ok(())
            });
        subscriptions.failed = Some(subscriptions.toast.Failed(&failed)?);
        Ok(subscriptions)
    }
}

impl Drop for ToastSubscriptions {
    /// Снимает все созданные подписки до освобождения самого баннера.
    fn drop(&mut self) {
        if let Some(token) = self.activated {
            let _ = self.toast.RemoveActivated(token);
        }
        if let Some(token) = self.dismissed {
            let _ = self.toast.RemoveDismissed(token);
        }
        if let Some(token) = self.failed {
            let _ = self.toast.RemoveFailed(token);
        }
    }
}

/// Передаёт событие, пока центр жив, без удержания его фоновым обработчиком.
fn send_event(events: &Weak<std_mpsc::Sender<Command>>, command: Command) {
    if let Some(events) = events.upgrade() {
        let _ = events.send(command);
    }
}

/// Сохраняет HRESULT и описание Windows в общем типе системной ошибки.
fn system_error(error: windows::core::Error) -> NotificationError {
    NotificationError::System(error.to_string())
}
