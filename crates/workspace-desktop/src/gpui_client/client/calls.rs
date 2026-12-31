//! Удерживает комнату звонка в окне и закрывает её при выходе или смене входа.

mod minimized;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

use gpui::{
    Bounds, Context, Div, Entity, FocusHandle, Render, RenderImage, ScrollHandle, Subscription,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, img, prelude::*, px,
    rgb, size,
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;
use workspace_core::{
    context::{OwnerContext, SessionGeneration},
    messenger::calls::WorkspaceCallError,
};

use super::Client;
use crate::{
    gpui_client::{
        conversation::OpenWorkspaceCall,
        ui::{Avatar, Button, ButtonAppearance, Icon, Palette, ThemeMode, popup},
    },
    livekit_media::{
        self,
        screen::{CaptureStatus, ScreenCapture, ScreenShare},
    },
};

/// Возвращает полную подпись демонстрации с номером для различения источников.
fn share_selector_label(index: usize, name: &str, fallback: &str) -> String {
    let name = if name.trim().is_empty() {
        fallback
    } else {
        name.trim()
    };
    format!("#{} · {}", index + 1, name)
}

/// Хранит фокус и прокрутку списка входящих демонстраций.
struct ShareSelector {
    scroll: ScrollHandle,                          // Прокрутка списка.
    focus: RefCell<BTreeMap<String, FocusHandle>>, // Фокус кнопок по SID публикации.
    last_focus: Rc<RefCell<Option<(String, usize, FocusHandle)>>>, // Последний фокус и его позиция.
    last_selected: RefCell<Option<String>>,        // Последняя показанная демонстрация.
}

impl ShareSelector {
    /// Создаёт пустой список с собственной прокруткой.
    fn new() -> Self {
        Self {
            scroll: ScrollHandle::new(),
            focus: RefCell::default(),
            last_focus: Rc::default(),
            last_selected: RefCell::default(),
        }
    }

    /// Показывает источники с переносом строк и прокруткой к клавиатурному фокусу.
    fn render(
        &self,
        items: Vec<(String, String)>,
        selected: Option<&str>,
        palette: Palette,
        disabled: bool,
        app: &mut gpui::App,
        on_select: impl Fn(String, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<Div> {
        // При смене источника из-за отключения трека показываем новый выбор.
        if self.last_selected.borrow().as_deref() != selected {
            *self.last_selected.borrow_mut() = selected.map(str::to_owned);
            if let Some(index) = items
                .iter()
                .position(|(sid, _)| Some(sid.as_str()) == selected)
            {
                self.scroll.scroll_to_item(index);
            }
        }
        let focus: Vec<_> = {
            let mut focus = self.focus.borrow_mut();
            focus.retain(|sid, _| items.iter().any(|(id, _)| id == sid));
            items
                .iter()
                .map(|(sid, _)| {
                    (
                        sid.clone(),
                        focus
                            .entry(sid.clone())
                            .or_insert_with(|| app.focus_handle())
                            .clone(),
                    )
                })
                .collect()
        };
        let focus_for_scroll = focus.clone();
        let selected_for_focus = selected.map(str::to_owned);
        let scroll = self.scroll.clone();
        let last_focus = self.last_focus.clone();
        let on_select = Rc::new(on_select);
        div()
            .on_children_prepainted(move |_, window, app| {
                let focused = focus_for_scroll
                    .iter()
                    .enumerate()
                    .find(|(_, (_, handle))| handle.is_focused(window))
                    .map(|(index, (sid, handle))| (sid.clone(), index, handle.clone()));
                let previous = last_focus.replace(focused.clone());
                if let Some((sid, index, handle)) = focused {
                    if !previous.as_ref().is_some_and(|(old_sid, old_index, _)| {
                        *old_sid == sid && *old_index == index
                    }) {
                        let scroll = scroll.clone();
                        window.defer(app, move |window, _| {
                            if handle.is_focused(window) {
                                scroll.scroll_to_item(index);
                                window.refresh();
                            }
                        });
                    }
                } else if !disabled
                    && let Some((_, _, old_handle)) = previous
                    && old_handle.is_focused(window)
                    && let Some((_, new_handle)) = focus_for_scroll
                        .iter()
                        .find(|(sid, _)| Some(sid.as_str()) == selected_for_focus.as_deref())
                        .or_else(|| focus_for_scroll.first())
                {
                    // Удалённая кнопка передаёт фокус только если он всё ещё был в списке.
                    let new_handle = new_handle.clone();
                    window.defer(app, move |window, _| {
                        if old_handle.is_focused(window) {
                            window.focus(&new_handle);
                            window.refresh();
                        }
                    });
                }
            })
            .id("call-share-selector")
            .w_full()
            .max_h(px(100.))
            .flex_none()
            .overflow_y_scroll()
            .flex()
            .flex_wrap()
            .gap_2()
            .track_scroll(&self.scroll)
            .children(items.into_iter().enumerate().map(|(index, (sid, label))| {
                let selected = selected == Some(sid.as_str());
                let hint = label.clone();
                let on_select = on_select.clone();
                let mut button = Button::new(
                    gpui::SharedString::from(format!("call-share-select-{sid}")),
                    "",
                );
                button.icon = Some(if selected {
                    Icon::Check
                } else {
                    Icon::CallScreen
                });
                button.disabled = disabled;
                button
                    .render(palette, Some(&focus[index].1), move |_, app| {
                        on_select(sid.clone(), app)
                    })
                    .max_w(px(180.))
                    .flex_none()
                    .child(div().min_w_0().truncate().child(label))
                    .when(selected, |button| {
                        button.bg(rgb(0x1c2b20)).border_color(rgb(0x26c038))
                    })
                    .tooltip(move |_, app| popup::tooltip(palette, hint.clone().into(), app))
            }))
    }
}

/// Создаёт токен захвата под тем же замком, который использует остановка звонка.
fn capture_token(
    slot: &Mutex<Arc<AtomicBool>>,
    call_stop: &watch::Receiver<bool>,
    cancel: &watch::Sender<bool>,
) -> Option<Arc<AtomicBool>> {
    let mut slot = slot.lock().unwrap();
    if *call_stop.borrow() {
        return None;
    }
    let token = Arc::new(AtomicBool::new(false));
    cancel.send_replace(false);
    *slot = token.clone();
    Some(token)
}

/// Проверяет отмену после подключения, сохраняя комнату для закрытия.
async fn finish_connect<T>(
    connection: impl std::future::Future<Output = T>,
    stop: &watch::Receiver<bool>,
) -> (T, bool) {
    let result = connection.await;
    let stopped = *stop.borrow();
    (result, stopped)
}

/// Оформление кнопки на панели звонка.
#[derive(Clone, Copy, PartialEq)]
enum CallButtonTone {
    Normal,   // Обычное действие.
    Active,   // Включённая демонстрация.
    End,      // Завершение звонка.
    Disabled, // Действие временно недоступно.
}

/// Рисует кнопку звонка с подсказкой и поддержкой клавиатуры.
fn call_icon_button(
    id: &'static str,
    hint: &'static str,
    icon: Icon,
    palette: Palette,
    tone: CallButtonTone,
    focus: Option<&FocusHandle>,
    action: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let mut button = Button::new(id, "");
    button.disabled = tone == CallButtonTone::Disabled;
    let background = match tone {
        CallButtonTone::End => 0xf04c4c,
        CallButtonTone::Active => 0x1c2b20,
        _ => 0x373737,
    };
    let foreground = match tone {
        CallButtonTone::Disabled => 0x777777,
        CallButtonTone::Active => 0x26c038,
        _ => 0xffffff,
    };
    button
        .render(palette, focus, action)
        .w(px(72.))
        .min_w(px(72.))
        .h(px(52.))
        .flex_none()
        .px_0()
        .rounded(px(8.))
        .bg(rgb(background))
        .child(icon.element(px(40.), rgb(foreground).into()))
        .tooltip(move |_, app| crate::gpui_client::ui::popup::tooltip(palette, hint.into(), app))
        .debug_selector(move || id.into())
}

/// Действие кнопки на экране состояния звонка.
#[derive(Clone, Copy)]
enum StatusAction {
    Close,   // Закрыть завершённую комнату.
    Replace, // Выйти и перейти в другую комнату.
    Cancel,  // Остаться в текущей комнате.
}

/// Действие с устройством текущей комнаты.
#[derive(Clone, Copy)]
enum DeviceAction {
    Microphone,          // Переключить микрофон.
    Camera,              // Переключить камеру.
    Share,               // Открыть выбор источника или остановить демонстрацию.
    SelectScreen(usize), // Выбрать источник в списке.
    ConfirmShare(u64),   // Опубликовать источник из текущего предпросмотра.
    CancelShare,         // Закрыть выбор источника.
}

/// Состояние выбора и публикации экрана для панели звонка.
#[derive(Clone, Default)]
enum ShareState {
    #[default]
    Idle, // Демонстрация выключена.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Picking(Vec<livekit_media::screen::ScreenSource>), // Источники для выбора.
    PreparingPreview, // Ожидается системный выбор или первый локальный кадр.
    Preview(u64, Arc<RenderImage>), // Номер захвата и локальный кадр.
    Pending,          // Начинается публикация после подтверждения.
    Active,           // Публикация экрана включена.
    Failed,           // Не удалось начать или остановить публикацию.
    SourceUnavailable, // Источник исчез или не дал кадр для предпросмотра.
}

/// Результат звонка хранит момент завершения и причину сообщения.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CallFinish {
    Ended(Instant), // Комната завершилась после входа или сервер подтвердил её завершение.
    Failed(Instant), // Войти в комнату не удалось.
}

impl CallFinish {
    /// Возвращает момент остановки счётчика.
    fn at(self) -> Instant {
        match self {
            Self::Ended(at) | Self::Failed(at) => at,
        }
    }

    /// Возвращает ключ сообщения для экрана и карточки.
    fn label(self) -> &'static str {
        match self {
            Self::Ended(_) => "call.ended",
            Self::Failed(_) => "call.disconnected",
        }
    }
}

/// Данные для экрана и карточки одного звонка.
#[derive(Debug, PartialEq)]
struct CallPresentation {
    terminal: Option<&'static str>, // Ключ сообщения после завершения или отказа входа.
    elapsed: Option<u64>,           // Длительность в секундах до завершения или текущего момента.
    sharing: bool,                  // Остановка доступна, пока комната и демонстрация работают.
}

impl CallPresentation {
    /// Согласует состояние комнаты, счётчик и действия для обоих экранов.
    fn new(
        started: Option<Instant>,
        finished: Option<CallFinish>,
        stopping: bool,
        share: &ShareState,
        now: Instant,
    ) -> Self {
        Self {
            terminal: finished.map(CallFinish::label),
            elapsed: started.map(|start| {
                finished
                    .map_or(now, CallFinish::at)
                    .saturating_duration_since(start)
                    .as_secs()
            }),
            sharing: finished.is_none()
                && !stopping
                && matches!(
                    share,
                    ShareState::Active | ShareState::Pending | ShareState::PreparingPreview
                ),
        }
    }
}

/// Представление комнаты и сигналы управления фоновым соединением.
pub(super) struct CallView {
    picker_focus: FocusHandle,        // Фокус области выбора источника.
    picker_cancel_focus: FocusHandle, // Возвращает фокус к отмене при переходе назад.
    share_focus: FocusHandle,         // Возвращает фокус кнопке демонстрации.
    title: Option<String>,            // Название канала на момент входа в комнату.
    pub(super) separate: bool,        // Режим окна фиксируется при входе.
    shown_screen_preview: Option<Arc<RenderImage>>, // Кадр предпросмотра в графическом кеше.
    shown_local: Option<Arc<RenderImage>>, // Последний показанный кадр камеры.
    shown_remote: BTreeMap<String, livekit_media::RemoteVideo>, // Кадры отдельных удалённых публикаций.
    participants: watch::Receiver<BTreeMap<String, livekit_media::RemoteParticipantView>>, // Участники, включая выключивших камеру.
    reconnecting: watch::Receiver<bool>, // Состояние восстановления соединения.
    share: watch::Receiver<ShareState>,  // Состояние выбора и публикации экрана.
    share_stop: Arc<Mutex<Arc<AtomicBool>>>, // Немедленно прекращает передачу кадров.
    share_cancel: watch::Sender<bool>,   // Будит обработчик для удаления публикации.
    selected_share: Option<String>, // Выбранная демонстрация сохраняется при новых публикациях.
    share_selector: ShareSelector,  // Прокрутка и фокус списка входящих демонстраций.
    started: Option<Instant>,       // Время начала звонка для счётчика.
    _clock: gpui::Task<()>,         // Обновляет счётчик раз в секунду.
    window: Option<WindowHandle<CallWindow>>, // Окно звонка, если оно открыто.
    attempt: u64,                   // Номер конкретной попытки входа.
    finished: Option<CallFinish>,   // Итог и время завершения соединения.
    media_ended: Option<Instant>,   // Медиа завершено, освобождение ресурсов ещё может идти.
    stopping: bool,                 // Ожидаем освобождения устройств и выхода.
    owner: OwnerContext,            // Владелец входа.
    generation: SessionGeneration,  // Поколение входа.
    meet: Uuid,                     // Комната текущего звонка.
    stop: watch::Sender<bool>,      // Закрывает соединение, в том числе во время входа.
    speakers: watch::Receiver<(bool, bool)>, // Говорят ли локальный и удалённый участники.
    local_frames: watch::Receiver<Option<Arc<RenderImage>>>, // Последний кадр своей камеры.
    frames: watch::Receiver<BTreeMap<String, livekit_media::RemoteVideo>>, // Кадры удалённых публикаций.
    controls: mpsc::Sender<DeviceAction>, // Команды включения устройств.
    devices: watch::Receiver<(bool, bool)>, // Фактическое состояние микрофона и камеры.
    pub(super) minimized: bool,           // Сохраняет соединение при возврате к истории.
    pending: Option<OpenWorkspaceCall>,   // Вторая комната ждёт подтверждения.
    _updates: gpui::Task<()>,             // Будит окно при получении кадра.
}

/// Отдельное окно показывает состояние комнаты, которым владеет клиент.
struct CallWindow {
    client: Entity<Client>, // Клиент удерживает комнату при закрытии окна.
    attempt: u64,           // Окно относится к одной попытке входа.
    _observe: Subscription, // Обновляет окно при изменении клиента.
    #[cfg(target_os = "macos")]
    _native_minimize: Option<crate::gpui_client::platform_window::call_window::MinimizeObserver>, // Подписка на AppKit.
    #[cfg(target_os = "macos")]
    _native_updates: Option<gpui::Task<()>>, // Передаёт состояние окна клиенту.
}

impl Render for CallWindow {
    /// Рисует комнату с палитрой этого окна.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let content = self.client.update(cx, |client, cx| {
            client
                .call
                .as_ref()
                .filter(|call| call.attempt == self.attempt && !call.stopping)
                .map(|call| call.render(palette, window, cx, false))
        });
        if let Some(content) = content {
            content
        } else {
            window.remove_window();
            div()
        }
    }
}

impl Client {
    /// Открывает окно текущей комнаты после сворачивания.
    pub(super) fn open_call_window(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let attempt = call.attempt;
        if !call.separate {
            if let Some(call) = self.call.as_mut() {
                call.minimized = false;
            }
            cx.notify();
            return;
        }
        let title = crate::gpui_client::preferences::Preferences::read(cx)
            .language
            .tr("call.messageTitle");
        let client = cx.entity();
        // GPUI рисует окно сразу при открытии. Сначала завершаем обновление клиента.
        cx.defer(move |app| {
            let Some(call) = client
                .read(app)
                .call
                .as_ref()
                .filter(|call| call.attempt == attempt && !call.stopping)
            else {
                return;
            };
            if let Some(window) = call.window {
                let _ = window.update(app, |_, window, _| {
                    #[cfg(target_os = "macos")]
                    crate::gpui_client::platform_window::call_window::restore(window);
                    window.activate_window();
                });
                return;
            }
            let bounds = Bounds::centered(None, size(px(800.), px(560.)), app);
            let weak = client.downgrade();
            let view_client = client.clone();
            let result = app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some(title.into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |window, cx| {
                    window.on_window_should_close(cx, move |_, cx| {
                        let _ = weak.update(cx, |client, cx| {
                            if let Some(call) =
                                client.call.as_mut().filter(|call| call.attempt == attempt)
                            {
                                call.cancel_share_preview();
                                call.window = None;
                                call.minimized = true;
                                cx.notify();
                            }
                        });
                        true
                    });
                    cx.new(|cx| {
                        let observe = cx.observe(&view_client, |_, _, cx| cx.notify());
                        #[cfg(target_os = "macos")]
                        let (native_minimize, native_updates) = {
                            let handle = window.window_handle();
                            let native = crate::gpui_client::platform_window::call_window::MinimizeObserver::install(window);
                            match native {
                                Some((observer, mut state)) => {
                                    let client = view_client.downgrade();
                                    let updates = cx.spawn(async move |_, cx| {
                                        while state.changed().await.is_ok() {
                                            let minimized = *state.borrow_and_update();
                                            let _ = client.update(cx, |client, cx| {
                                                // Старое окно той же попытки не управляет новым окном.
                                                if let Some(call) = client.call.as_mut().filter(|call| {
                                                    call.attempt == attempt
                                                        && call.window.is_some_and(|window| gpui::AnyWindowHandle::from(window) == handle)
                                                        && !call.stopping
                                                }) {
                                                    if minimized {
                                                        call.cancel_share_preview();
                                                    }
                                                    call.minimized = minimized;
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    });
                                    (Some(observer), Some(updates))
                                }
                                None => (None, None),
                            }
                        };
                        CallWindow {
                            client: view_client,
                            attempt,
                            _observe: observe,
                            #[cfg(target_os = "macos")]
                            _native_minimize: native_minimize,
                            #[cfg(target_os = "macos")]
                            _native_updates: native_updates,
                        }
                    })
                },
            );
            if let Ok(window) = result {
                client.update(app, |client, cx| {
                    if let Some(call) = client.call.as_mut().filter(|call| call.attempt == attempt)
                    {
                        call.window = Some(window);
                        call.minimized = false;
                        cx.notify();
                    }
                });
            }
        });
    }

    /// Открывает комнату или просит подтвердить замену текущего звонка.
    pub(super) fn request_workspace_call(
        &mut self,
        target: &OpenWorkspaceCall,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_allowed(cx)
            || !self
                .conversation
                .as_ref()
                .is_some_and(|view| view.read(cx).current_address() == &target.address)
        {
            return;
        }
        if self
            .call
            .as_ref()
            .is_some_and(|call| call.finished.is_some() && call.pending.is_none())
        {
            if let Some(mut call) = self.call.take() {
                call.release_images(cx);
            }
        }
        if let Some(call) = self.call.as_mut() {
            if call.stopping {
                call.pending = Some(OpenWorkspaceCall {
                    address: target.address.clone(),
                    message: target.message,
                    meet: target.meet,
                });
                cx.notify();
                return;
            }
            if !call.stopping
                && call.owner == target.address.route.owner
                && call.generation == target.address.generation
                && call.meet == target.meet
            {
                call.minimized = false;
            } else {
                call.pending = Some(OpenWorkspaceCall {
                    address: target.address.clone(),
                    message: target.message,
                    meet: target.meet,
                });
                call.minimized = false;
            }
            self.open_call_window(cx);
            cx.notify();
            return;
        }
        self.start_workspace_call(target, cx);
        self.open_call_window(cx);
    }

    /// Запускает соединение с проверенной комнатой в рабочем потоке.
    fn start_workspace_call(&mut self, target: &OpenWorkspaceCall, cx: &mut Context<Self>) {
        let Some(device) = self.runtime.call_device() else {
            return;
        };
        let address = target.address.clone();
        let scope = address.route.scope;
        let meet = target.meet;
        let message = target.message;
        let attempt = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed);
        let (done_tx, mut done) = tokio::sync::oneshot::channel::<()>();
        let (ended_tx, mut ended) = tokio::sync::oneshot::channel();
        let (timing, mut timing_rx) = watch::channel((None::<Instant>, None::<Instant>));
        let (stop, stop_rx) = watch::channel(false);
        let (frames_tx, mut frames) = watch::channel(BTreeMap::new());
        let (participants_tx, mut participants_rx) = watch::channel(BTreeMap::new());
        let view_participants = participants_rx.clone();
        let (reconnect_tx, mut reconnect_rx) = watch::channel(false);
        let view_reconnect = reconnect_rx.clone();
        let (share_tx, mut share_rx) = watch::channel(ShareState::Idle);
        let view_share = share_rx.clone();
        let share_stop = Arc::new(Mutex::new(Arc::new(AtomicBool::new(false))));
        let capture_stop = share_stop.clone();
        let (share_cancel, mut share_cancel_rx) = watch::channel(false);
        let reset_share_cancel = share_cancel.clone();
        let (speakers_tx, mut speakers_rx) = watch::channel((false, false));
        let speakers = speakers_rx.clone();
        let (preview_tx, mut preview_rx) = watch::channel(None);
        let local_frames = preview_rx.clone();
        let (controls, mut commands) = mpsc::channel(8);
        let (devices_tx, mut devices) = watch::channel((false, false));
        let view_devices = devices.clone();
        let runtime = self.runtime.clone();
        let owner = address.route.owner.clone();
        let generation = address.generation;
        let view_frames = frames.clone();
        let source_address = address.clone();
        let updates = cx.spawn(async move |weak, cx| {
            let result = runtime.request(move |services| async move {
                // Задача владеет grant до закрытия комнаты и переживает сворачивание окна.
                tokio::spawn(async move {
                    // Закрытие канала означает завершение всех действий, включая ранний выход.
                    let _done = done_tx;
                    let auth = services.auth;
                    let messenger = services.messenger;
                    if *stop_rx.borrow() { return; }
                    let grant = match messenger
                        .join_workspace_call(&services.sync, &owner, generation, scope, meet, device)
                        .await
                    {
                        Ok(grant) => grant,
                        Err(WorkspaceCallError::Ended) => {
                            let _ = ended_tx.send(());
                            return;
                        }
                        Err(_) => {
                            log::warn!("event=workspace_call_failed stage=join");
                            return;
                        }
                    };
                    if !*stop_rx.borrow() {
                        let credentials = grant.with_access(|url, token| (url.to_string(), zeroize::Zeroizing::new(token.to_owned())));
                        let (connection, stopped) = finish_connect(
                            livekit_media::connect(&credentials.0, &credentials.1), &stop_rx
                        ).await;
                        drop(credentials);
                        if connection.is_err() { log::warn!("event=workspace_call_failed stage=rtc_connect"); }
                        if let Ok((room, mut events)) = connection {
                            if stopped {
                                let _ = room.close().await;
                            } else {
                            log::info!("event=workspace_call_rtc_connected");
                            'media: {
                            // ADM нужен для воспроизведения и после выключения микрофона.
                            let Ok(audio) = livekit::PlatformAudio::new() else {
                                log::warn!("event=workspace_call_failed stage=audio");
                                let _ = room.close().await;
                                break 'media;
                            };
                            let mut microphone = match livekit_media::Microphone::publish(&room, &audio).await {
                                Ok(microphone) => {
                                    log::info!("event=workspace_call_audio_ready");
                                    Some(microphone)
                                },
                                Err(_) => {
                                    log::warn!("event=workspace_call_failed stage=microphone");
                                    let _ = room.close().await;
                                    break 'media;
                                }
                            };
                            #[cfg(target_os = "macos")]
                            let mut camera: Option<livekit_media::Camera> = None;
                            timing.send_modify(|(started, _)| *started = Some(Instant::now()));
                            devices_tx.send_replace((microphone.is_some(), false));
                            let mut stop_rx = stop_rx;
                            participants_tx.send_replace(livekit_media::participants(&room));
                            let mut video_tasks: HashMap<String, tokio::task::JoinHandle<()>> = HashMap::new();
                            let mut share: Option<ScreenShare> = None;
                            let mut preparing: Option<(u64, ScreenCapture)> = None;
                            let mut starting: Option<std::pin::Pin<Box<dyn std::future::Future<Output = Result<livekit_media::screen::ScreenShare, Box<dyn std::error::Error + Send + Sync>>> + Send + '_>>> = None;
                            let (capture_status, mut capture_events) = watch::channel(CaptureStatus::Waiting);
                            let (screen_frame, screen_preview) = watch::channel(None);
                            loop {
                                tokio::select! {
                                    _ = stop_rx.changed() => break,
                                    command = commands.recv() => match command {
                                        Some(DeviceAction::Microphone) => {
                                            if let Some(active) = microphone.take() {
                                                if active.close(&room, &audio).await.is_err() { break; }
                                            } else {
                                                match livekit_media::Microphone::publish(&room, &audio).await {
                                                    Ok(active) => microphone = Some(active),
                                                    Err(_) => break,
                                                }
                                            }
                                            #[cfg(target_os = "macos")]
                                            let video = camera.is_some();
                                            #[cfg(not(target_os = "macos"))]
                                            let video = false;
                                            devices_tx.send_replace((microphone.is_some(), video));
                                        }
                                        Some(DeviceAction::Camera) => {
                                            #[cfg(target_os = "macos")]
                                            {
                                                if let Some(active) = camera.take() {
                                                    active.close(&room).await;
                                                    preview_tx.send_replace(None);
                                                } else {
                                                    camera = livekit_media::Camera::publish(&room, preview_tx.clone()).await.ok();
                                                }
                                                devices_tx.send_replace((microphone.is_some(), camera.is_some()));
                                            }
                                        }
                                        Some(DeviceAction::Share) => {
                                            if *stop_rx.borrow() { continue; }
                                            if *reconnect_tx.borrow() { continue; }
                                            if starting.is_some() || preparing.is_some() { continue; }
                                            if let Some(active) = share.take() {
                                                active.close(&room).await;
                                                share_tx.send_replace(ShareState::Idle);
                                            } else {
                                                #[cfg(target_os = "macos")]
                                                {
                                                    let Some(token) = capture_token(&capture_stop, &stop_rx, &reset_share_cancel) else { continue; };
                                                    share_cancel_rx.borrow_and_update();
                                                    capture_status.send_replace(CaptureStatus::Waiting);
                                                    share_tx.send_replace(ShareState::PreparingPreview);
                                                    let id = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed);
                                                    preparing = Some((id, ScreenCapture::start(None, true, screen_frame.clone(), capture_status.clone(), token)));
                                                }
                                                #[cfg(not(target_os = "macos"))]
                                                {
                                                    let sources = tokio::task::spawn_blocking(livekit_media::screen::sources).await.unwrap_or_default();
                                                    share_tx.send_replace(if sources.is_empty() { ShareState::Failed } else { ShareState::Picking(sources) });
                                                }
                                            }
                                        }
                                        Some(DeviceAction::SelectScreen(index)) => {
                                            if *stop_rx.borrow() { continue; }
                                            if *reconnect_tx.borrow() { continue; }
                                            let selection = match &*share_tx.borrow() {
                                                ShareState::Picking(sources) => sources.get(index).cloned(),
                                                _ => None,
                                            };
                                            if let Some(selection) = selection {
                                                let Some(token) = capture_token(&capture_stop, &stop_rx, &reset_share_cancel) else { continue; };
                                                share_cancel_rx.borrow_and_update();
                                                capture_status.send_replace(CaptureStatus::Waiting);
                                                let preview = cfg!(target_os = "windows");
                                                let capture = ScreenCapture::start(Some(selection), preview, screen_frame.clone(), capture_status.clone(), token);
                                                if preview {
                                                    let id = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed);
                                                    share_tx.send_replace(ShareState::PreparingPreview);
                                                    preparing = Some((id, capture));
                                                } else {
                                                    share_tx.send_replace(ShareState::Pending);
                                                    starting = Some(Box::pin(ScreenShare::publish(&room, capture)));
                                                }
                                            }
                                        }
                                        Some(DeviceAction::ConfirmShare(id)) => {
                                            if *stop_rx.borrow() || *reconnect_tx.borrow() || *share_cancel_rx.borrow()
                                                || !matches!(&*share_tx.borrow(), ShareState::Preview(current, _) if *current == id)
                                                || *capture_events.borrow() != CaptureStatus::Ready
                                            { continue; }
                                            if let Some((_, capture)) = preparing.take() {
                                                log::info!("event=workspace_call_screen_share_confirmed");
                                                screen_frame.send_replace(None);
                                                share_tx.send_replace(ShareState::Pending);
                                                starting = Some(Box::pin(ScreenShare::publish(&room, capture)));
                                            }
                                        }
                                        Some(DeviceAction::CancelShare) => {
                                            if matches!(&*share_tx.borrow(), ShareState::Picking(_)) {
                                                share_tx.send_replace(ShareState::Idle);
                                            }
                                        }
                                        None => break,
                                    },
                                    result = async {
                                        match starting.as_mut() {
                                            Some(future) => future.await,
                                            None => std::future::pending().await,
                                        }
                                    } => {
                                        starting.take();
                                        match result {
                                            Ok(active) => { share = Some(active); share_tx.send_replace(ShareState::Active); }
                                            Err(_) => { share_tx.send_replace(if *share_cancel_rx.borrow() { ShareState::Idle } else { ShareState::Failed }); }
                                        }
                                    }
                                    _ = share_cancel_rx.changed() => {
                                        if *share_cancel_rx.borrow() && starting.is_none() {
                                            screen_frame.send_replace(None);
                                            if let Some((_, capture)) = preparing.take() {
                                                log::info!("event=workspace_call_screen_preview_cancelled");
                                                share_tx.send_replace(ShareState::Idle);
                                                capture.close().await;
                                            } else {
                                                let stopped = match share.take() { Some(active) => active.close(&room).await, None => true };
                                                share_tx.send_replace(if stopped { ShareState::Idle } else { ShareState::Failed });
                                            }
                                        }
                                    }
                                    _ = capture_events.changed() => {
                                        let status = *capture_events.borrow_and_update();
                                        match status {
                                            CaptureStatus::Ready => {
                                                let frame = screen_preview.borrow().clone();
                                                if let (Some((id, _)), Some(frame)) = (&preparing, frame)
                                                    && !*share_cancel_rx.borrow()
                                                {
                                                    log::info!("event=workspace_call_screen_preview_ready");
                                                    share_tx.send_replace(ShareState::Preview(*id, frame));
                                                }
                                            }
                                            CaptureStatus::Cancelled | CaptureStatus::Failed if starting.is_none() => {
                                                let cancelled = *share_cancel_rx.borrow() || status == CaptureStatus::Cancelled;
                                                share_tx.send_replace(if cancelled { ShareState::Idle } else if preparing.is_some() { ShareState::SourceUnavailable } else { ShareState::Failed });
                                                if let Some((_, capture)) = preparing.take() {
                                                    if cancelled {
                                                        log::info!("event=workspace_call_screen_preview_cancelled");
                                                    } else {
                                                        log::warn!("event=workspace_call_screen_preview_source_unavailable");
                                                    }
                                                    capture.close().await;
                                                }
                                                if let Some(active) = share.take() { active.close(&room).await; }
                                            }
                                            _ => {}
                                        }
                                    }
                                    event = events.recv() => {
                                      match event {
                                        Some(livekit::RoomEvent::Reconnecting) => { reconnect_tx.send_replace(true); }
                                        Some(livekit::RoomEvent::Reconnected) => { reconnect_tx.send_replace(false); }
                                        Some(livekit::RoomEvent::ActiveSpeakersChanged { speakers }) => {
                                            let local = room.local_participant().identity();
                                            speakers_tx.send_replace((
                                                speakers.iter().any(|speaker| speaker.identity() == local),
                                                speakers.iter().any(|speaker| speaker.identity() != local),
                                            ));
                                        }
                                        Some(livekit::RoomEvent::TrackSubscribed { track: livekit::prelude::RemoteTrack::Video(track), publication, participant }) => {
                                            let sid = publication.sid().to_string();
                                            let screen = track.source() == livekit::prelude::TrackSource::Screenshare;
                                            let name = participant.name();
                                            frames_tx.send_modify(|videos| {
                                                videos.insert(sid.clone(), livekit_media::RemoteVideo { identity: participant.identity().0, muted: track.is_muted(), screen, name, frame: None });
                                            });
                                            if let Some(task) = video_tasks.remove(&sid) { task.abort(); }
                                            video_tasks.insert(sid.clone(), tokio::spawn(livekit_media::receive_remote_video(track, sid, frames_tx.clone())));
                                        }
                                        Some(livekit::RoomEvent::TrackUnsubscribed { track: livekit::prelude::RemoteTrack::Video(_), publication, .. }) => {
                                            let sid = publication.sid().to_string();
                                            if let Some(task) = video_tasks.remove(&sid) { task.abort(); }
                                            frames_tx.send_modify(|videos| { videos.remove(&sid); });
                                        }
                                    Some(livekit::RoomEvent::Disconnected { .. }) | None => {
                                        log::info!("event=workspace_call_disconnected stage=rtc"); break;
                                    },
                                        Some(livekit::RoomEvent::TrackMuted { publication, .. }) => {
                                            let sid = publication.sid().to_string();
                                            frames_tx.send_modify(|videos| { if let Some(video) = videos.get_mut(&sid) { video.muted = true; video.frame = None; } });
                                        }
                                        Some(livekit::RoomEvent::TrackUnmuted { publication, .. }) => {
                                            let sid = publication.sid().to_string();
                                            frames_tx.send_modify(|videos| { if let Some(video) = videos.get_mut(&sid) { video.muted = false; } });
                                        }
                                        _ => {}
                                      }
                                      participants_tx.send_replace(livekit_media::participants(&room));
                                    }
                                }
                            }
                            // Завершение фиксируем до асинхронного освобождения устройств и grant.
                            timing.send_modify(|(_, finished)| *finished = Some(Instant::now()));
                            drop(starting);
                            if let Some((_, capture)) = preparing { capture.close().await; }
                            screen_frame.send_replace(None);
                            share_tx.send_replace(ShareState::Idle);
                            for (_, task) in video_tasks { task.abort(); }
                            if let Some(share) = share { share.close(&room).await; }
                            #[cfg(target_os = "macos")]
                            if let Some(camera) = camera { camera.close(&room).await; }
                            if let Some(microphone) = microphone {
                                let _ = microphone.close(&room, &audio).await;
                            }
                            let _ = room.close().await;
                            drop(audio);
                            }
                            }
                        }
                    }
                    let _ = messenger.leave_workspace_meet(&auth, grant).await;
                });
            }).await;
            if result.is_ok() {
                let mut timing_open = true;
                loop {
                    tokio::select! {
                        _ = &mut done => break,
                        changed = timing_rx.changed(), if timing_open => {
                            if changed.is_err() { timing_open = false; }
                        },
                        changed = speakers_rx.changed() => if changed.is_err() { break; },
                        changed = preview_rx.changed() => if changed.is_err() { break; },
                        changed = frames.changed() => if changed.is_err() { break; },
                        changed = devices.changed() => if changed.is_err() { break; },
                        changed = share_rx.changed() => if changed.is_err() { break; },
                        changed = participants_rx.changed() => if changed.is_err() { break; },
                        changed = reconnect_rx.changed() => if changed.is_err() { break; },
                    }
                    if weak.update(cx, |client, cx| {
                        if let Some(call) = client.call.as_mut().filter(|call| call.attempt == attempt) {
                            let current_preview = match &*call.share.borrow() {
                                ShareState::Preview(_, image) => Some(image.clone()),
                                _ => None,
                            };
                            if call.shown_screen_preview.as_ref().map(Arc::as_ptr) != current_preview.as_ref().map(Arc::as_ptr)
                                && let Some(old) = std::mem::replace(&mut call.shown_screen_preview, current_preview)
                            {
                                cx.defer(move |app| app.drop_image(old, None));
                            }
                            let local = call.local_frames.borrow().clone();
                            let remote = call.frames.borrow().clone();
                            let same_local = match (call.shown_local.as_ref(), local.as_ref()) {
                                (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                                (None, None) => true,
                                _ => false,
                            };
                            if !same_local {
                                if let Some(old) = std::mem::replace(&mut call.shown_local, local) {
                                    cx.defer(move |app| app.drop_image(old, None));
                                }
                            }
                            for (sid, old) in &call.shown_remote {
                                let same = remote.get(sid).and_then(|v| v.frame.as_ref()).zip(old.frame.as_ref()).is_some_and(|(new, old)| Arc::ptr_eq(new, old));
                                if !same && let Some(image) = old.frame.clone() {
                                    cx.defer(move |app| app.drop_image(image, None));
                                }
                            }
                            if !call.selected_share.as_ref().is_some_and(|sid| remote.get(sid).is_some_and(|video| video.screen && !video.muted)) {
                                call.selected_share = remote.iter().find(|(_, video)| video.screen && !video.muted).map(|(sid, _)| sid.clone());
                            }
                            call.shown_remote = remote;
                            let timing = *timing_rx.borrow_and_update();
                            call.apply_timing(timing);
                        }
                        cx.notify();
                    }).is_err() { return; }
                }
            }
            let ended = ended.try_recv().is_ok();
            let _ = weak.update(cx, |client, cx| {
                if ended && let Some(conversation) = &client.conversation {
                    conversation.update(cx, |view, cx| {
                        if view.address() == &source_address {
                            view.workspace_meet_did_end(message, meet, cx);
                        }
                    });
                }
                if client.call.as_ref().is_some_and(|call| call.attempt == attempt) {
                    if client.call.as_ref().is_some_and(|call| call.stopping) {
                        let pending = client.call.take().and_then(|mut call| {
                            call.release_images(cx);
                            call.pending.take()
                        });
                        if let Some(target) = pending {
                            client.request_workspace_call(&target, cx);
                        }
                    } else if let Some(call) = client.call.as_mut() {
                        // Завершение может прийти раньше уведомления об устройствах.
                        if call.started.is_none() {
                            call.started = timing_rx.borrow().0;
                        }
                        let at = timing_rx.borrow().1.unwrap_or_else(Instant::now);
                        call.finished = Some(if ended || call.started.is_some() {
                            CallFinish::Ended(at)
                        } else {
                            CallFinish::Failed(at)
                        });
                    }
                    cx.notify();
                }
            });
        });
        let clock = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if weak
                    .update(cx, |client, cx| {
                        if client.call.as_ref().is_some_and(|call| {
                            call.attempt == attempt
                                && call.finished.is_none()
                                && call.media_ended.is_none()
                        }) {
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false)
                    == false
                {
                    break;
                }
            }
        });
        let title = self
            .conversation
            .as_ref()
            .and_then(|view| view.read(cx).call_heading());
        self.call = Some(CallView {
            picker_focus: cx.focus_handle(),
            picker_cancel_focus: cx.focus_handle(),
            share_focus: cx.focus_handle(),
            title,
            separate: crate::gpui_client::preferences::Preferences::read(cx).separate_call_window,
            shown_screen_preview: None,
            shown_local: None,
            shown_remote: BTreeMap::new(),
            participants: view_participants,
            reconnecting: view_reconnect,
            share: view_share,
            share_stop,
            share_cancel,
            selected_share: None,
            share_selector: ShareSelector::new(),
            started: None,
            _clock: clock,
            window: None,
            attempt,
            finished: None,
            media_ended: None,
            stopping: false,
            owner: address.route.owner,
            generation,
            meet,
            stop,
            speakers,
            local_frames,
            frames: view_frames,
            controls,
            devices: view_devices,
            minimized: false,
            pending: None,
            _updates: updates,
        });
        cx.notify();
    }
}

impl CallView {
    /// Обновляет время медиа до окончания очистки комнаты.
    fn apply_timing(&mut self, (started, ended): (Option<Instant>, Option<Instant>)) {
        self.started = self.started.or(started);
        self.media_ended = self.media_ended.or(ended);
    }

    /// Возвращает общие данные для полного экрана и свёрнутой карточки.
    fn presentation(&self) -> CallPresentation {
        CallPresentation::new(
            self.started,
            self.finished.or(self.media_ended.map(CallFinish::Ended)),
            self.stopping,
            &self.share.borrow(),
            Instant::now(),
        )
    }

    /// Сразу останавливает кадры, затем просит обработчик удалить публикацию.
    fn stop_sharing(&self) {
        let stop = self.share_stop.lock().unwrap();
        stop.store(true, Ordering::SeqCst);
        self.share_cancel.send_replace(true);
    }

    /// Закрывает локальный выбор при скрытии окна звонка.
    fn cancel_share_preview(&self) {
        match &*self.share.borrow() {
            ShareState::PreparingPreview | ShareState::Preview(_, _) => self.stop_sharing(),
            ShareState::Picking(_) => {
                let _ = self.controls.try_send(DeviceAction::CancelShare);
            }
            _ => {}
        }
    }

    /// Освобождает кадры, загруженные в графический кеш GPUI.
    pub(super) fn release_images(&mut self, cx: &mut Context<Client>) {
        let mut images: Vec<_> = std::mem::take(&mut self.shown_remote)
            .into_values()
            .filter_map(|video| video.frame)
            .collect();
        images.extend(self.shown_local.take());
        images.extend(self.shown_screen_preview.take());
        for image in images {
            cx.defer(move |app| app.drop_image(image, None));
        }
    }

    /// Останавливает комнату при смене входа и скрывает её из окна.
    pub(super) fn stop_for_session_change(&mut self) -> bool {
        if self.finished.is_some() {
            return true;
        }
        if !self.stopping {
            self.stopping = true;
            self.minimized = true;
            self.pending = None;
            self.stop.send_replace(true);
            self.stop_sharing();
        }
        false
    }

    /// Проверяет, что окно всё ещё показывает тот же действующий вход.
    pub(super) fn belongs_to(
        &self,
        session: &crate::gpui_client::contracts::AccountSession,
    ) -> bool {
        self.owner == session.owner && self.generation == session.generation
    }

    /// Рисует комнату поверх рабочей области.
    pub(super) fn render(
        &self,
        _palette: Palette,
        window: &mut Window,
        cx: &mut Context<Client>,
        inline: bool,
    ) -> Div {
        let attempt = self.attempt;
        let locale =
            crate::gpui_client::preferences::Preferences::read_for(cx, &self.owner).language;
        let dark = Palette::for_mode(ThemeMode::Dark);
        let compact = window.viewport_size().width < px(520.);
        let picking = self.finished.is_none()
            && self.media_ended.is_none()
            && !self.stopping
            && matches!(
                &*self.share.borrow(),
                ShareState::Picking(_) | ShareState::Preview(_, _)
            );
        if picking && !self.picker_focus.contains_focused(window, cx) {
            window.focus(&self.picker_focus);
        } else if !picking && self.picker_focus.contains_focused(window, cx) {
            window.focus(&self.share_focus);
        }
        // Кнопки работают через тот же UI-кит, включая Tab, Enter и пробел.
        let client = cx.entity().downgrade();
        let action =
            |id: &'static str, label: &'static str, primary: bool, operation: StatusAction| {
                let client = client.clone();
                let mut button = Button::new(id, label);
                if primary {
                    button.appearance = ButtonAppearance::Primary;
                }
                button
                    .render(dark, None, move |_, app| {
                        let _ = client.update(app, |client, cx| {
                            let Some(call) =
                                client.call.as_mut().filter(|call| call.attempt == attempt)
                            else {
                                return;
                            };
                            match operation {
                                StatusAction::Close => {
                                    // Задача ещё владеет grant до завершения очистки.
                                    if call.finished.is_none() {
                                        return;
                                    }
                                    let mut call = client.call.take().unwrap();
                                    call.release_images(cx);
                                }
                                StatusAction::Replace => {
                                    if call.finished.is_some() {
                                        // Очистка уже завершилась, проверяем маршрут перед новым входом.
                                        if let Some(target) = call.pending.take() {
                                            client.request_workspace_call(&target, cx);
                                        }
                                    } else {
                                        call.stopping = true;
                                        call.stop.send_replace(true);
                                        call.stop_sharing();
                                    }
                                }
                                StatusAction::Cancel => {
                                    call.pending = None;
                                }
                            }
                            cx.notify();
                        });
                    })
                    .debug_selector(move || id.into())
            };
        let presentation = self.presentation();
        let status = if self.pending.is_some() {
            Some((
                locale.tr("call.replace"),
                div()
                    .flex()
                    .gap_2()
                    .child(action(
                        "call-cancel",
                        locale.tr("call.cancel"),
                        false,
                        StatusAction::Cancel,
                    ))
                    .child(action(
                        "call-replace",
                        locale.tr("call.leave"),
                        true,
                        StatusAction::Replace,
                    )),
            ))
        } else if let Some(key) = presentation.terminal {
            Some((
                locale.tr(key),
                div().when(self.finished.is_some(), |view| {
                    view.child(action(
                        "call-close",
                        locale.tr("call.close"),
                        true,
                        StatusAction::Close,
                    ))
                }),
            ))
        } else {
            None
        };
        if let Some((message, actions)) = status {
            return div()
                .size_full()
                .bg(rgb(0x202020))
                .text_color(gpui::white())
                .flex()
                .flex_col()
                .p_5()
                .gap_5()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .text_size(px(20.))
                        .child(locale.tr("call.messageTitle")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .max_w(px(420.))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_4()
                                .child(div().text_center().text_size(px(16.)).child(message)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_end()
                        .px_2()
                        .child(actions),
                );
        }
        let (microphone, camera) = *self.devices.borrow();
        let tile = |label: &str,
                    active: bool,
                    frame: Option<Arc<RenderImage>>,
                    muted: bool,
                    screen: bool| {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .rounded_lg()
                .bg(rgb(0x373737))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .when(frame.is_none(), |tile| {
                    tile.child(
                        Avatar::from_initials(
                            label
                                .chars()
                                .next()
                                .unwrap_or('?')
                                .to_uppercase()
                                .to_string(),
                        )
                        .render_at(
                            dark,
                            px(72.),
                            gpui::Hsla::from(rgb(0x505050)),
                        ),
                    )
                })
                .children(frame.map(|frame| {
                    img(frame).absolute().size_full().object_fit(if screen {
                        gpui::ObjectFit::Contain
                    } else {
                        gpui::ObjectFit::Cover
                    })
                }))
                .child(
                    div()
                        .absolute()
                        .bottom_2()
                        .left_2()
                        .right_2()
                        .flex()
                        .justify_center()
                        .bg(rgb(0x373737))
                        .rounded_md()
                        .px_2()
                        .child(format!("{}{}", label, if muted { " · ×" } else { "" })),
                )
                .child(
                    div()
                        .absolute()
                        .size_full()
                        .rounded_lg()
                        .border(px(3.))
                        .border_color(rgb(if active { 0x26c038 } else { 0x373737 })),
                )
        };
        let elapsed = presentation.elapsed;
        let shares: Vec<_> = self
            .shown_remote
            .iter()
            .filter(|(_, video)| video.screen && !video.muted)
            .collect();
        let selected_share = self
            .selected_share
            .as_ref()
            .filter(|sid| shares.iter().any(|(id, _)| id == sid))
            .or_else(|| shares.first().map(|(sid, _)| *sid));
        div()
            .size_full()
            .relative()
            .bg(rgb(0x1b1b1d))
            .text_color(rgb(0xffffff))
            .flex()
            .flex_col()
            .p_5()
            .gap_5()
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_size(px(20.))
                    .child(locale.tr("call.messageTitle"))
                    .when(*self.reconnecting.borrow(), |header| {
                        header.child(
                            div()
                                .text_size(px(14.))
                                .child(locale.tr("call.reconnecting")),
                        )
                    })
                    .child(
                        elapsed
                            .map(|secs| {
                                div().text_size(px(14.)).child(format!(
                                    "{:02}:{:02}",
                                    secs / 60,
                                    secs % 60
                                ))
                            })
                            .unwrap_or_else(|| {
                                div().text_size(px(14.)).child(locale.tr("call.connecting"))
                            }),
                    )
                    .when(inline, |header| {
                        let weak = cx.entity().downgrade();
                        let hint = locale.tr("call.minimize");
                        let mut button = Button::new("call-minimize", "");
                        button.disabled = picking;
                        header.child(
                            div().absolute().top_0().right_0().child(
                                button
                                    .render(dark, None, move |_, app| {
                                        let _ = weak.update(app, |client, cx| {
                                            if let Some(call) = client
                                                .call
                                                .as_mut()
                                                .filter(|call| call.attempt == attempt)
                                            {
                                                call.minimized = true;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .w(px(32.))
                                    .min_w(px(32.))
                                    .h(px(32.))
                                    .px_0()
                                    .child(
                                        Icon::MailComposeMinimize.element(px(24.), gpui::white()),
                                    )
                                    .tooltip(move |_, app| {
                                        crate::gpui_client::ui::popup::tooltip(
                                            dark,
                                            hint.into(),
                                            app,
                                        )
                                    }),
                            ),
                        )
                    }),
            )
            .child({
                let selected = selected_share.and_then(|sid| self.shown_remote.get(sid));
                let participants = self.participants.borrow().clone();
                let mut tiles = vec![tile(
                    &locale.tr("call.local"),
                    self.speakers.borrow().0,
                    self.shown_local.clone(),
                    !microphone,
                    false,
                )];
                for (identity, participant) in &participants {
                    let frame = self
                        .shown_remote
                        .values()
                        .find(|video| !video.screen && !video.muted && video.identity == *identity)
                        .and_then(|video| video.frame.clone());
                    let name = if participant.name.is_empty() {
                        locale.tr("call.remote")
                    } else {
                        &participant.name
                    };
                    tiles.push(tile(
                        name,
                        participant.speaking,
                        frame,
                        participant.muted,
                        false,
                    ));
                }
                let count = tiles.len();
                let columns = if count > 4 { 3 } else { count.min(2) };
                let grid =
                    if selected.is_some() {
                        div()
                            .w_full()
                            .id("call-camera-strip")
                            .h(px(120.))
                            .overflow_x_scroll()
                            .flex()
                            .gap_3()
                            .children(tiles.into_iter().map(|tile| {
                                div().w(px(200.)).h_full().flex_none().flex().child(tile)
                            }))
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_h_0()
                            .grid()
                            .grid_cols(columns as u16)
                            .grid_rows(count.div_ceil(columns) as u16)
                            .gap_3()
                            .children(tiles)
                            .into_any_element()
                    };
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when_some(selected, |view, video| {
                        view.child(tile(
                            &format!(
                                "{} · {}",
                                if video.name.is_empty() {
                                    locale.tr("call.remote")
                                } else {
                                    &video.name
                                },
                                locale.tr("call.sharing")
                            ),
                            false,
                            video.frame.clone(),
                            false,
                            true,
                        ))
                    })
                    .child(grid)
            })
            .children((shares.len() > 1).then(|| {
                let items = shares
                    .iter()
                    .enumerate()
                    .map(|(index, (sid, video))| {
                        (
                            (*sid).clone(),
                            share_selector_label(index, &video.name, locale.tr("call.sharing")),
                        )
                    })
                    .collect();
                let weak = cx.entity().downgrade();
                self.share_selector.render(
                    items,
                    selected_share.map(String::as_str),
                    dark,
                    picking,
                    cx,
                    move |sid, app| {
                        let _ = weak.update(app, |client, cx| {
                            if let Some(call) = client
                                .call
                                .as_mut()
                                .filter(|call| call.attempt == attempt)
                                .filter(|call| {
                                    call.shown_remote
                                        .get(&sid)
                                        .is_some_and(|video| video.screen && !video.muted)
                                })
                            {
                                call.selected_share = Some(sid);
                                cx.notify();
                            }
                        });
                    },
                )
            }))
            .when(
                matches!(
                    &*self.share.borrow(),
                    ShareState::Failed | ShareState::SourceUnavailable
                ),
                |view| {
                    view.child(
                        div()
                            .flex()
                            .justify_center()
                            .text_size(px(14.))
                            .text_color(rgb(0xffa4a4))
                            .child(locale.tr(
                                if matches!(&*self.share.borrow(), ShareState::SourceUnavailable) {
                                    "call.shareSourceUnavailable"
                                } else {
                                    "call.shareFailed"
                                },
                            )),
                    )
                },
            )
            .when(
                matches!(
                    &*self.share.borrow(),
                    ShareState::Pending | ShareState::PreparingPreview
                ),
                |view| {
                    view.child(
                        div()
                            .flex()
                            .justify_center()
                            .text_size(px(14.))
                            .text_color(rgb(0xc5c5c5))
                            .child(locale.tr(match &*self.share.borrow() {
                                ShareState::PreparingPreview if cfg!(target_os = "macos") => {
                                    "call.sharePending"
                                }
                                ShareState::PreparingPreview => "call.sharePreviewLoading",
                                _ => "call.shareStarting",
                            })),
                    )
                },
            )
            .child({
                let sharing = presentation.sharing;
                let control = |id: &'static str,
                               hint: &'static str,
                               icon: Icon,
                               action: DeviceAction,
                               active: bool| {
                    let weak = cx.entity().downgrade();
                    let disabled = picking
                        || (matches!(action, DeviceAction::Share)
                            && *self.reconnecting.borrow()
                            && !sharing);
                    call_icon_button(
                        id,
                        hint,
                        icon,
                        dark,
                        if disabled {
                            CallButtonTone::Disabled
                        } else if active {
                            CallButtonTone::Active
                        } else {
                            CallButtonTone::Normal
                        },
                        if matches!(action, DeviceAction::Share) {
                            Some(&self.share_focus)
                        } else {
                            None
                        },
                        move |_, app| {
                            let _ = weak.update(app, |client, _| {
                                if let Some(call) =
                                    client.call.as_ref().filter(|call| call.attempt == attempt)
                                {
                                    if matches!(action, DeviceAction::Share)
                                        && matches!(
                                            &*call.share.borrow(),
                                            ShareState::Active
                                                | ShareState::Pending
                                                | ShareState::PreparingPreview
                                        )
                                    {
                                        call.stop_sharing();
                                    } else {
                                        let _ = call.controls.try_send(action);
                                    }
                                }
                            });
                        },
                    )
                    .when(compact, |button| button.w(px(48.)).min_w(px(48.)))
                };
                let weak = cx.entity().downgrade();
                let end = call_icon_button(
                    "call-end",
                    locale.tr("call.leave"),
                    Icon::CallHangup,
                    dark,
                    if picking {
                        CallButtonTone::Disabled
                    } else {
                        CallButtonTone::End
                    },
                    None,
                    move |_, app| {
                        let _ = weak.update(app, |client, cx| {
                            if let Some(call) =
                                client.call.as_mut().filter(|call| call.attempt == attempt)
                            {
                                call.stopping = true;
                                call.stop.send_replace(true);
                                call.stop_sharing();
                                cx.notify();
                            }
                        });
                    },
                )
                .when(compact, |button| button.w(px(48.)).min_w(px(48.)));
                let left = div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(compact, |group| group.gap_1())
                    .when(cfg!(target_os = "macos"), |view| {
                        view.child(control(
                            "call-camera",
                            locale.tr(if camera {
                                "call.cameraOff"
                            } else {
                                "call.cameraOn"
                            }),
                            if camera {
                                Icon::CallCamera
                            } else {
                                Icon::CallCameraOff
                            },
                            DeviceAction::Camera,
                            false,
                        ))
                    })
                    .child(control(
                        "call-microphone",
                        locale.tr(if microphone {
                            "call.mute"
                        } else {
                            "call.unmute"
                        }),
                        if microphone {
                            Icon::CallMicrophone
                        } else {
                            Icon::CallMicrophoneOff
                        },
                        DeviceAction::Microphone,
                        false,
                    ));
                let right = div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(end);
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .child(left)
                    .child(control(
                        "call-share",
                        locale.tr(if sharing {
                            "call.stopShare"
                        } else {
                            "call.share"
                        }),
                        Icon::CallScreen,
                        DeviceAction::Share,
                        sharing,
                    ))
                    .child(right)
            })
            .when_some(
                picking.then(|| self.share.borrow().clone()),
                |view, state| {
                    let preview = match &state {
                        ShareState::Preview(id, image) => Some((*id, image.clone())),
                        _ => None,
                    };
                    let weak = cx.entity().downgrade();
                    let panel =
                        div()
                            .w(px(if preview.is_some() { 640. } else { 420. }))
                            .max_w_full()
                            .when(preview.is_some(), |panel| panel.max_h_full())
                            .when(preview.is_none(), |panel| panel.max_h(px(400.)))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .bg(rgb(0x29292b))
                            .border_1()
                            .border_color(rgb(0x454547))
                            .rounded_lg()
                            .shadow_lg()
                            .occlude()
                            .track_focus(&self.picker_focus)
                            .on_action({
                                let region = self.picker_focus.clone();
                                move |_: &crate::gpui_client::NextControl, window, app| {
                                    app.stop_propagation();
                                    window.focus_next();
                                    if !region.contains_focused(window, app) {
                                        window.focus(&region);
                                        window.focus_next();
                                    }
                                }
                            })
                            .on_action({
                                let region = self.picker_focus.clone();
                                let cancel = self.picker_cancel_focus.clone();
                                move |_: &crate::gpui_client::PreviousControl, window, app| {
                                    app.stop_propagation();
                                    window.focus_prev();
                                    if !region.contains_focused(window, app) {
                                        window.focus(&cancel);
                                    }
                                }
                            })
                            .on_key_down({
                                let weak = weak.clone();
                                move |event: &gpui::KeyDownEvent, _, app| {
                                    if event.keystroke.key == "escape"
                                        && !event.keystroke.modifiers.modified()
                                    {
                                        app.stop_propagation();
                                        let _ = weak.update(app, |client, _| {
                                            if let Some(call) = client
                                                .call
                                                .as_ref()
                                                .filter(|call| call.attempt == attempt)
                                            {
                                                call.cancel_share_preview();
                                            }
                                        });
                                    }
                                }
                            })
                            .child(div().text_size(px(18.)).child(locale.tr(
                                if preview.is_some() {
                                    "call.sharePreview"
                                } else {
                                    "call.chooseScreen"
                                },
                            )))
                            .when_some(preview.as_ref(), |panel, (_, image)| {
                                panel
                                    .child(
                                        div()
                                            .id("call-screen-preview-image")
                                            .debug_selector(|| "call-screen-preview-image".into())
                                            .flex_none()
                                            .h((window.viewport_size().height - px(144.))
                                                .min(px(360.))
                                                .max(px(64.)))
                                            .bg(rgb(0x171719))
                                            .rounded_md()
                                            .overflow_hidden()
                                            .child(
                                                img(image.clone())
                                                    .size_full()
                                                    .object_fit(gpui::ObjectFit::Contain),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(rgb(0xc5c5c5))
                                            .child(locale.tr("call.sharePreviewLocal")),
                                    )
                            })
                            .when_some(
                                match state {
                                    ShareState::Picking(sources) => Some(sources),
                                    _ => None,
                                },
                                |panel, sources| {
                                    panel.child(
                                        div()
                                            .id("call-source-list")
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .children(sources.into_iter().enumerate().map(
                                                |(index, source)| {
                                                    let label = if source.title.trim().is_empty() {
                                                        format!(
                                                            "{} {}",
                                                            locale.tr(if source.window {
                                                                "call.window"
                                                            } else {
                                                                "call.screen"
                                                            }),
                                                            index + 1
                                                        )
                                                    } else {
                                                        source.title
                                                    };
                                                    let weak = weak.clone();
                                                    let mut button = Button::new(
                                                        ("call-screen-source", index),
                                                        label,
                                                    );
                                                    button.icon = Some(if source.window {
                                                        Icon::NewWindow
                                                    } else {
                                                        Icon::CallScreen
                                                    });
                                                    button
                                                        .render(dark, None, move |_, app| {
                                                            let _ = weak.update(app, |client, _| {
                                                    if let Some(call) = client
                                                        .call
                                                        .as_ref()
                                                        .filter(|call| call.attempt == attempt)
                                                    {
                                                        let _ = call.controls.try_send(
                                                            DeviceAction::SelectScreen(index),
                                                        );
                                                    }
                                                });
                                                        })
                                                        .w_full()
                                                        .h(px(44.))
                                                        .justify_start()
                                                        .px_3()
                                                        .bg(rgb(0x373737))
                                                },
                                            )),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("call-cancel-share", locale.tr("call.cancel"))
                                            .render(dark, Some(&self.picker_cancel_focus), {
                                                let weak = weak.clone();
                                                move |_, app| {
                                                    let _ = weak.update(app, |client, _| {
                                                        if let Some(call) = client
                                                            .call
                                                            .as_ref()
                                                            .filter(|call| call.attempt == attempt)
                                                        {
                                                            call.cancel_share_preview();
                                                        }
                                                    });
                                                }
                                            }),
                                    )
                                    .when_some(preview.as_ref(), |row, (id, _)| {
                                        let id = *id;
                                        let mut button = Button::new(
                                            "call-confirm-share",
                                            locale.tr("call.shareConfirm"),
                                        );
                                        button.appearance = ButtonAppearance::Primary;
                                        button.disabled = *self.reconnecting.borrow();
                                        row.child(
                                            button
                                                .render(dark, None, move |_, app| {
                                                    let _ = weak.update(app, |client, _| {
                                                        if let Some(call) = client
                                                            .call
                                                            .as_ref()
                                                            .filter(|call| call.attempt == attempt)
                                                        {
                                                            let _ = call.controls.try_send(
                                                                DeviceAction::ConfirmShare(id),
                                                            );
                                                        }
                                                    });
                                                })
                                                .debug_selector(|| "call-confirm-share".into()),
                                        )
                                    }),
                            );
                    view.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(gpui::Hsla::from(rgb(0x000000)).opacity(0.55))
                            .occlude()
                            .child(panel),
                    )
                },
            )
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    //! Проверяет открытие, сворачивание и завершение отдельного окна звонка.

    use super::*;
    use crate::gpui_client::{
        Options,
        contracts::{
            AccountSession, AccountSnapshot, ChatEntry, ChatRoute, ConversationAddress,
            NavigationRevision, RuntimeEvent,
        },
        preferences::Preferences,
        runtime::RuntimeClient,
    };
    use gpui::{TestAppContext, VisualTestContext};
    use workspace_core::auth::SessionStatus;
    use workspace_core::context::AccountId;

    /// Проверяет отмену, пока подключение ещё ожидает ответа.
    #[tokio::test]
    async fn stop_during_connect_prevents_media_start() {
        let (stop, receiver) = watch::channel(false);
        let (connected, wait) = tokio::sync::oneshot::channel();
        let (started, pending) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            finish_connect(
                async move {
                    started.send(()).unwrap();
                    wait.await
                },
                &receiver,
            )
            .await
        });
        pending.await.unwrap();
        stop.send_replace(true);
        connected.send(()).unwrap();
        let (connection, stopped) = task.await.unwrap();
        assert!(connection.is_ok());
        assert!(stopped);
    }

    /// Проверяет, что закрытие окна сохраняет комнату и позволяет открыть её снова.
    #[gpui::test]
    fn closing_call_window_keeps_room_until_end(cx: &mut TestAppContext) {
        let profile = tempfile::tempdir().unwrap();
        cx.update(|app| {
            crate::gpui_client::bind_keys(app);
            Preferences::install(profile.path(), app);
        });
        let (runtime, _events) = RuntimeClient::start_in(profile.path().into()).unwrap();
        let app_context = cx.clone();
        let (client, main) = cx.add_window_view(|_, cx| {
            Client::new_with_profile(
                Options::default(),
                runtime.clone(),
                profile.path().into(),
                cx,
            )
        });
        let (share_tx, view_share) = watch::channel(ShareState::Idle);
        let (share_cancel, mut share_cancelled) = watch::channel(false);
        let reset_share_cancel = share_cancel.clone();
        let (controls, mut control_rx) = mpsc::channel(8);
        main.update(|_, app| {
            client.update(app, |client, cx| {
                let (stop, _) = watch::channel(false);
                let (_, speakers) = watch::channel((false, false));
                let (_, local_frames) = watch::channel(None);
                let (_, frames) = watch::channel(BTreeMap::new());
                let (_, devices) = watch::channel((true, false));
                let owner = OwnerContext {
                    account_id: AccountId("test".into()),
                    server: "https://workspace.test".into(),
                    organization_id: "org".into(),
                    project_id: "project".into(),
                    user_id: "user".into(),
                };
                client.ready = true;
                client.received_accounts = true;
                client
                    .shell
                    .handle_runtime(RuntimeEvent::Accounts(vec![AccountSnapshot {
                        session: AccountSession {
                            owner: owner.clone(),
                            generation: SessionGeneration(1),
                        },
                        login: None,
                        status: SessionStatus::Active,
                        unread: None,
                    }]));
                client.call = Some(CallView {
                    picker_focus: cx.focus_handle(),
                    picker_cancel_focus: cx.focus_handle(),
                    share_focus: cx.focus_handle(),
                    title: None,
                    separate: true,
                    shown_screen_preview: None,
                    shown_local: None,
                    shown_remote: BTreeMap::new(),
                    participants: watch::channel(BTreeMap::new()).1,
                    reconnecting: watch::channel(false).1,
                    share: view_share,
                    share_stop: Arc::new(Mutex::new(Arc::new(AtomicBool::new(false)))),
                    share_cancel,
                    selected_share: None,
                    share_selector: ShareSelector::new(),
                    started: Some(Instant::now()),
                    _clock: cx.spawn(async move |_, _| std::future::pending().await),
                    window: None,
                    attempt: 1,
                    finished: None,
                    media_ended: None,
                    stopping: false,
                    owner,
                    generation: SessionGeneration(1),
                    meet: Uuid::from_u128(1),
                    stop,
                    speakers,
                    local_frames,
                    frames,
                    controls,
                    devices,
                    minimized: false,
                    pending: None,
                    _updates: cx.spawn(async move |_, _| std::future::pending().await),
                });
                client.open_call_window(cx);
            })
        });
        main.run_until_parked();
        let handle = main.read(|app| client.read(app).call.as_ref().unwrap().window.unwrap());
        assert_eq!(app_context.windows().len(), 2);
        let mut call_ui = VisualTestContext::from_window(handle.into(), &app_context);
        let mic = call_ui
            .debug_bounds("call-microphone")
            .expect("Кнопка микрофона видна");
        call_ui.simulate_click(mic.center(), gpui::Modifiers::none());
        assert!(matches!(
            control_rx.try_recv(),
            Ok(DeviceAction::Microphone)
        ));

        // Выбор источника удерживает клавиатуру внутри панели до отмены.
        share_tx.send_replace(ShareState::Picking(vec![
            livekit_media::screen::ScreenSource::fixture(1, false, "Экран"),
            livekit_media::screen::ScreenSource::fixture(2, true, "Окно"),
        ]));
        main.update(|_, app| client.update(app, |_, cx| cx.notify()));
        main.run_until_parked();
        for key in [
            "tab",
            "tab",
            "tab",
            "tab",
            "shift-tab",
            "shift-tab",
            "shift-tab",
            "shift-tab",
        ] {
            call_ui.simulate_keystrokes(key);
            call_ui.update(|window, app| {
                assert!(
                    client
                        .read(app)
                        .call
                        .as_ref()
                        .unwrap()
                        .picker_focus
                        .contains_focused(window, app)
                );
            });
        }
        call_ui.simulate_keystrokes("escape");
        assert!(matches!(
            control_rx.try_recv(),
            Ok(DeviceAction::CancelShare)
        ));
        // Кнопка подтверждения появляется только у локального кадра.
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(16, 9),
        )]));
        share_tx.send_replace(ShareState::Preview(42, image.clone()));
        main.update(|_, app| client.update(app, |_, cx| cx.notify()));
        main.run_until_parked();
        assert!(control_rx.try_recv().is_err());
        assert!(
            call_ui
                .debug_bounds("call-screen-preview-image")
                .unwrap()
                .size
                .height
                > px(200.)
        );
        let confirm = call_ui
            .debug_bounds("call-confirm-share")
            .expect("Кнопка публикации видна");
        call_ui.simulate_click(confirm.center(), gpui::Modifiers::none());
        assert!(matches!(
            control_rx.try_recv(),
            Ok(DeviceAction::ConfirmShare(42))
        ));
        call_ui.simulate_keystrokes("escape");
        assert!(*share_cancelled.borrow());
        assert!(control_rx.try_recv().is_err());

        share_tx.send_replace(ShareState::SourceUnavailable);
        main.update(|_, app| client.update(app, |_, cx| cx.notify()));
        main.run_until_parked();
        call_ui.simulate_click(confirm.center(), gpui::Modifiers::none());
        assert!(!matches!(
            control_rx.try_recv(),
            Ok(DeviceAction::ConfirmShare(_))
        ));
        reset_share_cancel.send_replace(false);
        share_cancelled.borrow_and_update();
        share_tx.send_replace(ShareState::Preview(43, image));
        main.update(|_, app| client.update(app, |_, cx| cx.notify()));
        main.run_until_parked();
        assert!(call_ui.simulate_close());
        assert!(*share_cancelled.borrow());
        // Тестовая платформа возвращает решение обработчика, закрытие выполняем явно.
        call_ui.update(|window, _| window.remove_window());
        main.run_until_parked();
        assert!(main.read(|app| client.read(app).call.as_ref().unwrap().minimized));
        let card = main
            .debug_bounds("workspace-minimized-call")
            .expect("Карточка звонка видна");
        assert_eq!(card.size.height, px(93.));
        assert!(main.debug_bounds("call-restore").is_some());
        share_tx.send_replace(ShareState::Active);
        main.update(|_, app| client.update(app, |_, cx| cx.notify()));
        main.run_until_parked();
        let stop_share = main
            .debug_bounds("call-stop-share")
            .expect("Остановка доступна в карточке");
        main.simulate_click(stop_share.center(), gpui::Modifiers::none());
        main.run_until_parked();
        assert!(*share_cancelled.borrow());
        // Медиа уже закончилось, но задача ещё удерживает grant при очистке.
        let start = main.read(|app| client.read(app).call.as_ref().unwrap().started.unwrap());
        let end = start + Duration::from_secs(47);
        main.update(|_, app| {
            client.update(app, |client, cx| {
                let call = client.call.as_mut().unwrap();
                call.share_cancel.send_replace(false);
                call.apply_timing((Some(start), Some(end)));
                assert!(call.finished.is_none());
                assert_eq!(call.presentation().elapsed, Some(47));
                assert!(!call.presentation().sharing);
                cx.notify();
            })
        });
        main.run_until_parked();
        // GPUI хранит старые debug bounds, поэтому проверяем действие в прежней точке.
        main.simulate_click(stop_share.center(), gpui::Modifiers::none());
        main.run_until_parked();
        assert!(!*share_cancelled.borrow());
        main.update(|_, app| client.update(app, |client, cx| client.open_call_window(cx)));
        main.run_until_parked();
        assert_eq!(app_context.windows().len(), 2);
        let handle = main.read(|app| client.read(app).call.as_ref().unwrap().window.unwrap());
        let mut call_ui = VisualTestContext::from_window(handle.into(), &app_context);
        assert!(call_ui.debug_bounds("call-close").is_none());
        // Запрос другого звонка во время очистки требует подтверждения и после неё.
        main.update(|_, app| {
            client.update(app, |client, cx| {
                let call = client.call.as_mut().unwrap();
                call.pending = Some(OpenWorkspaceCall {
                    address: ConversationAddress {
                        route: ChatRoute {
                            owner: call.owner.clone(),
                            scope: workspace_core::storage::HistoryScope {
                                stream_id: Uuid::from_u128(2),
                                topic_id: None,
                            },
                            entry: ChatEntry::Latest,
                        },
                        generation: call.generation,
                        revision: NavigationRevision(1),
                    },
                    message: Uuid::from_u128(3),
                    meet: Uuid::from_u128(4),
                });
                cx.notify();
            })
        });
        main.run_until_parked();
        assert!(call_ui.debug_bounds("call-replace").is_some());
        main.update(|_, app| {
            client.update(app, |client, cx| {
                let call = client.call.as_mut().unwrap();
                call.finished = Some(CallFinish::Ended(end));
                assert!(call.pending.is_some());
                cx.notify();
            })
        });
        main.run_until_parked();
        let cancel = call_ui.debug_bounds("call-cancel").unwrap();
        call_ui.simulate_click(cancel.center(), gpui::Modifiers::none());
        main.run_until_parked();
        assert!(main.read(|app| client.read(app).call.as_ref().unwrap().pending.is_none()));
        main.update(|_, app| {
            client.update(app, |client, cx| {
                let call = client.call.as_mut().unwrap();
                call.started = None;
                call.media_ended = None;
                call.finished = Some(CallFinish::Failed(Instant::now()));
                cx.notify();
            })
        });
        main.run_until_parked();
        let close = call_ui
            .debug_bounds("call-close")
            .expect("Кнопка закрытия ошибки видна");
        call_ui.simulate_click(close.center(), gpui::Modifiers::none());
        main.run_until_parked();
        assert!(main.read(|app| client.read(app).call.is_none()));
        assert_eq!(app_context.windows().len(), 1);
        futures::executor::block_on(runtime.shutdown());
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod share_selector_tests {
    //! Проверяет подписи и клавиатурный выбор демонстрации в узком окне.

    use gpui::{
        Context, FocusHandle, KeyBinding, KeyUpEvent, Keystroke, Render, TestAppContext, Window,
        div, prelude::*, px, size,
    };

    use super::{Palette, ShareSelector, ThemeMode, share_selector_label};

    gpui::actions!(share_selector_test, [Next]);

    /// Показывает рабочий селектор с длинными именами.
    struct SelectorView {
        selector: ShareSelector,  // Рабочий список демонстраций.
        initial: FocusHandle,     // Начальный фокус перед списком.
        selected: Option<String>, // Последний выбранный источник.
        inserted: bool,           // Новый источник перед существующими.
        removed: bool,            // Сфокусированный источник отключился.
    }

    impl Render for SelectorView {
        /// Рисует список с теми же кнопками и прокруткой, что в звонке.
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let weak = cx.entity().downgrade();
            let mut items: Vec<_> = (0..8)
                .filter(|index| !self.removed || *index != 1)
                .map(|index| {
                    (
                        index.to_string(),
                        share_selector_label(index, "", "Screen sharing"),
                    )
                })
                .collect();
            if self.inserted {
                items.insert(0, ("new".into(), "Новый экран".into()));
            }
            let selector = self.selector.render(
                items,
                self.selected.as_deref(),
                Palette::for_mode(ThemeMode::Dark),
                false,
                cx,
                move |sid, app| {
                    let _ = weak.update(app, |view, cx| {
                        view.selected = Some(sid);
                        cx.notify();
                    });
                },
            );
            div()
                .size_full()
                .track_focus(&self.initial)
                .on_action(|_: &Next, window, _| window.focus_next())
                .child(selector)
        }
    }

    /// Пустые имена получают разные номера, а непустые сохраняют полный текст.
    #[test]
    fn labels_distinguish_unnamed_sources() {
        assert_eq!(share_selector_label(0, "  ", "Экран"), "#1 · Экран");
        assert_eq!(share_selector_label(1, "", "Экран"), "#2 · Экран");
        assert_eq!(
            share_selector_label(2, "  Длинное имя  ", "Экран"),
            "#3 · Длинное имя"
        );
    }

    /// Tab прокручивает список к последнему источнику и позволяет выбрать его.
    #[gpui::test]
    fn narrow_selector_reveals_keyboard_focus(cx: &mut TestAppContext) {
        cx.update(|app| app.bind_keys([KeyBinding::new("tab", Next, None)]));
        let (view, ui) = cx.add_window_view(|window, cx| {
            let initial = cx.focus_handle();
            window.focus(&initial);
            SelectorView {
                selector: ShareSelector::new(),
                initial,
                selected: None,
                inserted: false,
                removed: false,
            }
        });
        ui.simulate_resize(size(px(180.), px(140.)));
        ui.run_until_parked();
        for _ in 0..8 {
            ui.simulate_keystrokes("tab");
            ui.run_until_parked();
        }
        ui.update(|window, app| {
            let selector = &view.read(app).selector;
            assert!(selector.focus.borrow()["7"].is_focused(window));
            let bounds = selector.scroll.bounds_for_item(7).unwrap();
            let viewport = selector.scroll.bounds();
            let offset = selector.scroll.offset();
            assert!(offset.y < px(0.));
            assert!(bounds.top() + offset.y >= viewport.top());
            assert!(bounds.bottom() + offset.y <= viewport.bottom());
        });
        ui.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
        });
        ui.run_until_parked();
        ui.read(|app| assert_eq!(view.read(app).selected.as_deref(), Some("7")));
    }

    /// Вставка перед сфокусированным источником сохраняет его выбор по SID.
    #[gpui::test]
    fn inserting_source_keeps_focused_sid(cx: &mut TestAppContext) {
        cx.update(|app| app.bind_keys([KeyBinding::new("tab", Next, None)]));
        let (view, ui) = cx.add_window_view(|window, cx| {
            let initial = cx.focus_handle();
            window.focus(&initial);
            SelectorView {
                selector: ShareSelector::new(),
                initial,
                selected: None,
                inserted: false,
                removed: false,
            }
        });
        ui.simulate_resize(size(px(180.), px(140.)));
        ui.run_until_parked();
        for _ in 0..2 {
            ui.simulate_keystrokes("tab");
            ui.run_until_parked();
        }
        ui.update(|window, app| {
            assert!(view.read(app).selector.focus.borrow()["1"].is_focused(window));
            view.update(app, |view, cx| {
                view.inserted = true;
                cx.notify();
            });
        });
        ui.run_until_parked();
        ui.update(|window, app| {
            assert!(view.read(app).selector.focus.borrow()["1"].is_focused(window));
        });
        ui.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
        });
        ui.run_until_parked();
        ui.read(|app| assert_eq!(view.read(app).selected.as_deref(), Some("1")));
        ui.update(|_, app| {
            view.update(app, |view, cx| {
                view.removed = true;
                view.selected = Some("new".into());
                cx.notify();
            });
        });
        ui.run_until_parked();
        ui.update(|window, app| {
            assert!(view.read(app).selector.focus.borrow()["new"].is_focused(window));
        });
    }
}
