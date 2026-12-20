//! Подключает центр уведомлений macOS, отправляет баннер и передаёт оболочке нажатие.
//! Цели баннеров хранятся в памяти процесса, а macOS получает только идентификатор запроса.

use std::collections::HashMap;
use std::future::Future;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::thread;

use block2::{Block, RcBlock};
use futures::{
    channel::{mpsc, oneshot},
    executor::block_on,
};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{ClassType, DeclaredClass, declare_class, mutability};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_user_notifications::{
    UNAlertStyle, UNAuthorizationOptions, UNAuthorizationStatus, UNErrorCode, UNErrorDomain,
    UNMutableNotificationContent, UNNotification, UNNotificationDefaultActionIdentifier,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSetting, UNNotificationSettings, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};

use super::{NotificationClick, NotificationError, NotificationPermission};

const CLICK_BUFFER: usize = 32;
const UPDATE_NOTICE_PREFIX: &str = "desktop-update-policy-";

/// Соединение с центром уведомлений и обработчик, который живёт вместе с ним.
pub(super) struct Center {
    center: Retained<UNUserNotificationCenter>, // Общий центр уведомлений приложения.
    _delegate: Retained<NotificationDelegate>,  // Центр держит слабую ссылку на обработчик.
    prefix: String, // Случайный префикс уведомлений об обновлении этой копии приложения.
    commands: std_mpsc::Sender<Command>, // Последовательно выполняет показы и закрытия баннеров сообщений.
    clicks: Arc<Mutex<ClickQueue>>,      // Цели баннеров и канал к оболочке, общие с обработчиком.
    click_receiver: Mutex<Option<mpsc::Receiver<NotificationClick>>>, // Поток, который оболочка забирает один раз.
    update_receiver: Mutex<Option<mpsc::Receiver<String>>>, // Теги обновлений из нажатых баннеров.
}

impl Center {
    /// Подключает обработчик активного окна, если процесс запущен из пакета .app.
    pub(super) fn new() -> Option<Self> {
        let bundle = NSBundle::mainBundle();
        // Центр уведомлений требует идентификатор приложения. Обычная программа cargo run его не имеет.
        if unsafe { bundle.bundleIdentifier() }.is_none()
            || !unsafe { bundle.bundlePath() }.to_string().ends_with(".app")
        {
            return None;
        }
        let center = unsafe { UNUserNotificationCenter::currentNotificationCenter() };
        let (sender, receiver) = mpsc::channel(CLICK_BUFFER);
        let (update_sender, update_receiver) = mpsc::channel(1);
        let clicks = Arc::new(Mutex::new(ClickQueue {
            groups: HashMap::new(),
            targets: HashMap::new(),
            sender,
            update_sender,
        }));
        let delegate = NotificationDelegate::new(Arc::clone(&clicks));
        unsafe { center.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        let (commands, requests) = std_mpsc::channel();
        let worker_clicks = Arc::clone(&clicks);
        thread::Builder::new()
            .name("workspace-notifications-macos".into())
            .spawn(move || run_worker(requests, &worker_clicks))
            .ok()?;
        Some(Self {
            center,
            _delegate: delegate,
            prefix: uuid::Uuid::new_v4().to_string(),
            commands,
            clicks,
            click_receiver: Mutex::new(Some(receiver)),
            update_receiver: Mutex::new(Some(update_receiver)),
        })
    }

    /// Передаёт оболочке очередь, которая уже принимает нажатия от macOS.
    pub(super) fn take_clicks(&self) -> Option<mpsc::Receiver<NotificationClick>> {
        self.click_receiver.lock().ok()?.take()
    }

    /// Передаёт нажатия, не связанные с аккаунтом и разговором.
    pub(super) fn take_update_clicks(&self) -> Option<mpsc::Receiver<String>> {
        self.update_receiver.lock().ok()?.take()
    }

    /// Добавляет тег выпуска в идентификатор системного баннера.
    pub(super) fn show_update(
        &self,
        tag: &str,
        title: &str,
        body: &str,
    ) -> impl Future<Output = Result<(), NotificationError>> + Send + 'static {
        let id = format!("{}/{UPDATE_NOTICE_PREFIX}{tag}", self.prefix);
        let (title, body) = (title.to_owned(), body.to_owned());
        let (sender, receiver) = oneshot::channel();
        read_permission(&self.center, move |permission| {
            if permission != NotificationPermission::Enabled {
                let _ = sender.send(Err(NotificationError::PermissionDenied));
                return;
            }
            let center = unsafe { UNUserNotificationCenter::currentNotificationCenter() };
            submit(&center, &id, &title, &body, sender);
        });
        await_callback(receiver)
    }

    /// Возвращает текущие настройки баннеров без запроса разрешения.
    pub(super) fn permission(
        &self,
    ) -> impl Future<Output = Result<NotificationPermission, NotificationError>> + Send + 'static
    {
        let (sender, receiver) = oneshot::channel();
        read_permission(&self.center, move |permission| {
            let _ = sender.send(Ok(permission));
        });
        await_callback(receiver)
    }

    /// Просит macOS показать диалог после нажатия кнопки в рабочем окне.
    pub(super) fn request_permission(
        &self,
    ) -> impl Future<Output = Result<(), NotificationError>> + Send + 'static {
        let (sender, receiver) = oneshot::channel();
        request_permission(&self.center, move |result| {
            let _ = sender.send(result);
        });
        await_callback(receiver)
    }

    /// Ставит замену баннера в очередь и сразу отзывает цель предыдущей версии.
    pub(super) fn show(
        &self,
        id: &str,
        title: &str,
        body: &str,
        target: NotificationClick,
    ) -> impl Future<Output = Result<(), NotificationError>> + Send + 'static + use<> {
        let request_id = uuid::Uuid::new_v4().to_string();
        let group = id.to_owned();
        if let Ok(mut queue) = self.clicks.lock() {
            queue.remember(group.clone(), request_id.clone(), target);
        }
        let (response, receiver) = oneshot::channel();
        let command = Command::Show {
            group,
            request_id,
            title: title.to_owned(),
            body: body.to_owned(),
            response,
        };
        let _ = self.commands.send(command);
        await_callback(receiver)
    }

    /// Отзывает цель сразу и ставит очистку доставленного и ожидающего баннера в очередь.
    pub(super) fn remove(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<(), NotificationError>> + Send + 'static + use<> {
        if let Ok(mut queue) = self.clicks.lock() {
            queue.remove_group(id);
        }
        let (response, receiver) = oneshot::channel();
        let _ = self.commands.send(Command::Remove(id.to_owned(), response));
        await_callback(receiver)
    }
}

/// Возвращает результат выполнения команды центра.
type Response = oneshot::Sender<Result<(), NotificationError>>;

/// Передаёт показы и закрытия единственному потоку, который ждёт ответы macOS.
enum Command {
    Show {
        group: String,      // Группа сообщений, для которой меняется баннер.
        request_id: String, // Точный идентификатор одной версии запроса macOS.
        title: String,      // Заголовок баннера.
        body: String,       // Текст баннера.
        response: Response, // Итог запроса на показ.
    },
    Remove(String, Response), // Группа сообщений и итог очистки.
}

/// Обрабатывает запросы по порядку, включая асинхронный ответ на каждый показ.
fn run_worker(requests: std_mpsc::Receiver<Command>, clicks: &Mutex<ClickQueue>) {
    let mut delivered = HashMap::<String, String>::new();
    for command in requests {
        autoreleasepool(|_| {
            let center = unsafe { UNUserNotificationCenter::currentNotificationCenter() };
            match command {
                Command::Show {
                    group,
                    request_id,
                    title,
                    body,
                    response,
                } => {
                    let result = show_group(
                        &center,
                        &mut delivered,
                        clicks,
                        &group,
                        &request_id,
                        &title,
                        &body,
                    );
                    let _ = response.send(result);
                }
                Command::Remove(group, response) => {
                    if let Some(id) = delivered.remove(&group) {
                        remove_request(&center, &id);
                    }
                    let _ = response.send(Ok(()));
                }
            }
        });
    }
}

/// Заменяет баннер, если его версия ещё актуальна после проверки разрешения.
fn show_group(
    center: &UNUserNotificationCenter,
    delivered: &mut HashMap<String, String>,
    clicks: &Mutex<ClickQueue>,
    group: &str,
    request_id: &str,
    title: &str,
    body: &str,
) -> Result<(), NotificationError> {
    if let Some(old) = delivered.remove(group) {
        remove_request(center, &old);
    }
    let is_current = || {
        clicks
            .lock()
            .is_ok_and(|queue| queue.is_current(group, request_id))
    };
    if !is_current() {
        return Ok(());
    }

    let (permission, settings) = oneshot::channel();
    read_permission(center, move |value| {
        let _ = permission.send(value);
    });
    let enabled = block_on(settings).map_err(|_| NotificationError::Unavailable)?
        == NotificationPermission::Enabled;
    if !is_current() {
        return Ok(());
    }
    if !enabled {
        if let Ok(mut queue) = clicks.lock() {
            queue.revoke(group, request_id);
        }
        return Err(NotificationError::PermissionDenied);
    }

    let (response, completion) = oneshot::channel();
    submit(center, request_id, title, body, response);
    let result = block_on(await_callback(completion));
    // Пока macOS подтверждала показ, чтение или замена могли отозвать эту версию.
    if result.is_ok() && is_current() {
        delivered.insert(group.to_owned(), request_id.to_owned());
    } else {
        remove_request(center, request_id);
        if let Ok(mut queue) = clicks.lock() {
            queue.revoke(group, request_id);
        }
    }
    result
}

/// Удаляет одну версию из обеих очередей macOS.
fn remove_request(center: &UNUserNotificationCenter, id: &str) {
    let identifiers = NSArray::from_vec(vec![NSString::from_str(id)]);
    unsafe {
        center.removePendingNotificationRequestsWithIdentifiers(&identifiers);
        center.removeDeliveredNotificationsWithIdentifiers(&identifiers);
    }
}

/// Передаёт запрос ОС и возвращает её асинхронный ответ.
fn submit(
    center: &UNUserNotificationCenter,
    id: &str,
    title: &str,
    body: &str,
    response: Response,
) {
    let content = unsafe { UNMutableNotificationContent::new() };
    let request = unsafe {
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(id),
            &content,
            None,
        )
    };
    let callback = RcBlock::new(once(move |error: *mut NSError| {
        let _ = response.send(system_result(unsafe { error.as_ref() }));
    }));
    unsafe { center.addNotificationRequest_withCompletionHandler(&request, Some(&callback)) };
}

/// Считывает актуальное разрешение и стиль баннеров, заданные пользователем.
fn read_permission(
    center: &UNUserNotificationCenter,
    complete: impl FnOnce(NotificationPermission) + Send + 'static,
) {
    let callback = RcBlock::new(once(move |settings: NonNull<UNNotificationSettings>| {
        let settings = unsafe { settings.as_ref() };
        let permission = match unsafe { settings.authorizationStatus() } {
            UNAuthorizationStatus::NotDetermined => NotificationPermission::NeedsPermission,
            UNAuthorizationStatus::Authorized
                if unsafe { settings.alertSetting() } == UNNotificationSetting::Enabled
                    && unsafe { settings.alertStyle() } != UNAlertStyle::None =>
            {
                NotificationPermission::Enabled
            }
            _ => NotificationPermission::NeedsSettings,
        };
        complete(permission);
    }));
    unsafe { center.getNotificationSettingsWithCompletionHandler(&callback) };
}

/// Открывает раздел уведомлений в новых и старых версиях macOS.
pub(super) fn open_settings() -> bool {
    let pane = if std::path::Path::new("/System/Applications/System Settings.app").exists() {
        "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
    } else {
        "x-apple.systempreferences:com.apple.preference.notifications"
    };
    let url = unsafe { NSURL::URLWithString(&NSString::from_str(pane)) };
    url.is_some_and(|url| unsafe { NSWorkspace::sharedWorkspace().openURL(&url) })
}

/// Хранит цели последних отправленных баннеров и передаёт известные клики приложению.
struct ClickQueue {
    groups: HashMap<String, String>, // Актуальный запрос каждой группы, даже после клика.
    targets: HashMap<String, NotificationClick>, // Цели запросов до получения первого клика.
    sender: mpsc::Sender<NotificationClick>, // Канал к подписке оболочки, допускает отправку до запуска окна.
    update_sender: mpsc::Sender<String>,     // Канал тегов из уведомлений об обновлении.
}

impl ClickQueue {
    /// Принимает новую версию группы и отзывает цель предыдущего запроса.
    fn remember(&mut self, group: String, id: String, click: NotificationClick) {
        self.remove_group(&group);
        self.groups.insert(group, id.clone());
        self.targets.insert(id, click);
    }

    /// Сверяет версию запроса с последним изменением группы.
    fn is_current(&self, group: &str, id: &str) -> bool {
        self.groups.get(group).is_some_and(|latest| latest == id)
    }

    /// Очищает группу только при совпадении версии, которую отклонила ОС.
    fn revoke(&mut self, group: &str, id: &str) {
        if self.is_current(group, id) {
            self.remove_group(group);
        }
    }

    /// Отзывает цель запроса, если удаляется вся группа.
    fn remove_group(&mut self, group: &str) {
        if let Some(id) = self.groups.remove(group) {
            self.targets.remove(&id);
        }
    }

    /// Передаёт цель один раз. Неизвестные идентификаторы игнорирует.
    fn dispatch(&mut self, id: &str) {
        if let Some(tag) = update_tag(id) {
            let _ = self.update_sender.try_send(tag.to_owned());
            return;
        }
        if let Some(click) = self.targets.get(id)
            && self.sender.try_send(click.clone()).is_ok()
        {
            self.targets.remove(id);
        }
    }
}

/// Извлекает тег только из идентификатора баннера приложения об обновлении.
fn update_tag(id: &str) -> Option<&str> {
    id.rsplit_once('/')
        .and_then(|(_, name)| name.strip_prefix(UPDATE_NOTICE_PREFIX))
        .filter(|tag| !tag.is_empty())
}

/// Просит разрешение только на показ уведомлений. Звук и счётчик на иконке не используются.
fn request_permission(
    center: &UNUserNotificationCenter,
    complete: impl FnOnce(Result<(), NotificationError>) + Send + 'static,
) {
    let callback = once(move |(granted, error): (Bool, *mut NSError)| {
        complete(system_result(unsafe { error.as_ref() }).and_then(|()| {
            if granted.as_bool() {
                Ok(())
            } else {
                Err(NotificationError::PermissionDenied)
            }
        }));
    });
    let wrapper =
        RcBlock::new(move |granted: Bool, error: *mut NSError| callback((granted, error)));
    unsafe {
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::UNAuthorizationOptionAlert,
            &wrapper,
        );
    }
}

/// Позволяет обработчику macOS передать результат ровно один раз и из любого потока.
fn once<T>(callback: impl FnOnce(T) + Send) -> impl Fn(T) + Send + Sync {
    let callback = Mutex::new(Some(callback));
    move |value| {
        let callback = callback.lock().ok().and_then(|mut slot| slot.take());
        if let Some(callback) = callback {
            callback(value);
        }
    }
}

/// Возвращает результат запроса или ошибку, если ОС закрыла обработчик без ответа.
async fn await_callback<T>(
    receiver: oneshot::Receiver<Result<T, NotificationError>>,
) -> Result<T, NotificationError> {
    receiver.await.unwrap_or_else(|_| {
        Err(NotificationError::System(
            "Центр уведомлений macOS не ответил".to_owned(),
        ))
    })
}

/// Преобразует ошибку macOS. Запрет может прийти после проверки, если местные настройки изменились.
fn system_result(error: Option<&NSError>) -> Result<(), NotificationError> {
    let Some(error) = error else {
        return Ok(());
    };
    let domain = error.domain();
    if unsafe { UNErrorDomain } == Some(&*domain)
        && error.code() == UNErrorCode::NotificationsNotAllowed.0
    {
        return Err(NotificationError::PermissionDenied);
    }
    Err(NotificationError::System(
        error.localizedDescription().to_string(),
    ))
}

declare_class!(
    /// Управляет показом баннера в активном окне и получает его нажатие от macOS.
    struct NotificationDelegate;

    // macOS вызывает обработчик из разных потоков. Общая очередь защищена Mutex.
    unsafe impl ClassType for NotificationDelegate {
        type Super = NSObject;
        type Mutability = mutability::Immutable;
        const NAME: &'static str = "WorkspaceDesktopNotificationDelegate";
    }

    impl DeclaredClass for NotificationDelegate {
        type Ivars = Arc<Mutex<ClickQueue>>;
    }
    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        /// Просит показать баннер и добавить его в историю центра уведомлений.
        #[allow(non_snake_case)]
        #[method(userNotificationCenter:willPresentNotification:withCompletionHandler:)]
        fn userNotificationCenter_willPresentNotification_withCompletionHandler(
            &self,
            _center: &UNUserNotificationCenter,
            notification: &UNNotification,
            completion: &Block<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            let id = unsafe { notification.request().identifier() }.to_string();
            let show = update_tag(&id).is_some()
                || self.ivars().lock().is_ok_and(|queue| queue.targets.contains_key(&id));
            let options = if show {
                UNNotificationPresentationOptions::UNNotificationPresentationOptionBanner
                    | UNNotificationPresentationOptions::UNNotificationPresentationOptionList
            } else {
                UNNotificationPresentationOptions::empty()
            };
            completion.call((options,));
        }

        /// Передаёт клик по баннеру, игнорирует закрытие и всегда отвечает системе.
        #[allow(non_snake_case)]
        #[method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:)]
        fn userNotificationCenter_didReceiveNotificationResponse_withCompletionHandler(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &Block<dyn Fn()>,
        ) {
            let action = unsafe { response.actionIdentifier() };
            if *action == *unsafe { UNNotificationDefaultActionIdentifier } {
                let id = unsafe { response.notification().request().identifier() };
                if let Ok(mut queue) = self.ivars().lock() {
                    queue.dispatch(&id.to_string());
                }
            }
            completion.call(());
        }
    }
);

impl NotificationDelegate {
    /// Создаёт обработчик с общей очередью, которую может читать любой поток macOS.
    fn new(clicks: Arc<Mutex<ClickQueue>>) -> Retained<Self> {
        let delegate = Self::alloc().set_ivars(clicks);
        // NSObject не требует дополнительных аргументов для init.
        unsafe { objc2::msg_send_id![super(delegate), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{StreamExt, executor::block_on};
    use workspace_core::{
        context::{AccountId, OwnerContext, SessionGeneration},
        notification_target::NotificationTarget,
        storage::HistoryScope,
    };

    /// Проверяет, что системный делегат зарегистрировал обработчик нажатия, а очередь сохраняет цель.
    #[test]
    fn registers_activation_and_buffers_the_exact_target_once() {
        let (sender, mut receiver) = mpsc::channel(CLICK_BUFFER);
        let (update_sender, mut update_receiver) = mpsc::channel(1);
        let clicks = Arc::new(Mutex::new(ClickQueue {
            groups: HashMap::new(),
            targets: HashMap::new(),
            sender,
            update_sender,
        }));
        let delegate = NotificationDelegate::new(Arc::clone(&clicks));
        assert!(delegate.respondsToSelector(objc2::sel!(
            userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:
        )));

        let click = NotificationClick {
            target: NotificationTarget {
                context: OwnerContext {
                    account_id: AccountId("recipient".into()),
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
            generation: SessionGeneration(42),
        };
        {
            let mut queue = delegate.ivars().lock().unwrap();
            queue.remember(
                "group".into(),
                "previous-process/banner".into(),
                click.clone(),
            );
            queue.remember(
                "group".into(),
                "current-process/banner".into(),
                click.clone(),
            );
            queue.revoke("group", "previous-process/banner");
            queue.dispatch("previous-process/banner");
            queue.dispatch("current-process/banner");
            queue.dispatch("current-process/banner");
            queue.remember(
                "group".into(),
                "current-process/removed".into(),
                click.clone(),
            );
            queue.remove_group("group");
            queue.dispatch("current-process/removed");
            queue.dispatch("current-process/desktop-update-policy-v0.1.10");
        }
        drop(delegate);
        drop(clicks);
        assert_eq!(block_on(update_receiver.next()).as_deref(), Some("v0.1.10"));

        assert_eq!(block_on(receiver.next()), Some(click));
        assert_eq!(block_on(receiver.next()), None);
    }
}
