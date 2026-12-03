//! Настраивает восстановление окна при запуске и связывает его режим с AppKit.

use std::{cell::Cell, ptr::NonNull, rc::Rc};

use block2::RcBlock;
use objc2::{
    class, msg_send, msg_send_id,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyObject, Bool, NSObject},
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSEvent,
    NSMouseEntered, NSMouseEnteredMask, NSMouseExited, NSMouseExitedMask,
    NSRequestUserAttentionType, NSWindowDidEnterFullScreenNotification,
    NSWindowDidExitFullScreenNotification,
};
use objc2_foundation::{
    CGFloat, MainThreadMarker, NSArray, NSNotification, NSNotificationCenter, NSPoint, NSRect,
    NSSize, NSString,
};

use crate::gpui_client::preferences::appearance::ThemeChoice;

/// Меняет оформление нативной рамки и диалогов. В режиме «Системная» убирает переопределение.
pub(in crate::gpui_client) fn set_application_theme(theme: ThemeChoice) {
    let Some(main_thread) = main_thread() else {
        return;
    };
    let appearance = match theme {
        ThemeChoice::Light => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
        ThemeChoice::Dark => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
        ThemeChoice::System => None,
    };
    NSApplication::sharedApplication(main_thread).setAppearance(appearance.as_deref());
}

/// Просит Dock коротко подсветить значок, когда окно приложения сейчас не активно.
pub(super) fn request_attention() {
    if main_thread().is_some() {
        unsafe {
            let application: Retained<NSObject> =
                msg_send_id![class!(NSApplication), sharedApplication];
            let _: isize = msg_send![&application, requestUserAttention: NSRequestUserAttentionType::NSInformationalRequest];
        }
    }
}

/// Отключает системное восстановление окон до запуска GPUI.
pub(in crate::gpui_client) fn disable_state_restoration() {
    autoreleasepool(|_| {
        // При восстановлении AppKit повторно вызывает обработчик GPUI 0.2.2,
        // пока тот держит блокировку окна (zed-industries/zed#42821).
        // Домен аргументов живёт в памяти процесса и сохраняет остальные ключи запуска.
        unsafe {
            let defaults: Retained<NSObject> =
                msg_send_id![class!(NSUserDefaults), standardUserDefaults];
            let domain = NSString::from_str("NSArgumentDomain");
            let current: Retained<NSObject> =
                msg_send_id![&defaults, volatileDomainForName: &*domain];
            let arguments: Retained<NSObject> = msg_send_id![&current, mutableCopy];
            for (key, value) in [
                ("NSQuitAlwaysKeepsWindows", Bool::NO),
                ("ApplePersistenceIgnoreState", Bool::YES),
            ] {
                let key = NSString::from_str(key);
                let flag: Retained<NSObject> =
                    msg_send_id![class!(NSNumber), numberWithBool: value];
                let _: () = msg_send![&arguments, setObject: &*flag, forKey: &*key];
            }
            let _: () = msg_send![&defaults, removeVolatileDomainForName: &*domain];
            let _: () = msg_send![&defaults, setVolatileDomain: &*arguments, forName: &*domain];
        }
    });
}

/// Удостоверяет главный поток перед вызовами AppKit.
pub(super) fn main_thread() -> Option<MainThreadMarker> {
    // Типизированный API NSThread не включён в зависимостях клиента.
    let is_main: Bool = unsafe { msg_send![class!(NSThread), isMainThread] };
    if !is_main.as_bool() {
        return None;
    }
    // NSThread подтвердил, что этот код выполняется на главном потоке.
    Some(unsafe { MainThreadMarker::new_unchecked() })
}

/// Окно текущего процесса, которое устанавливает адаптер Workspace.
#[derive(Clone)]
pub(super) struct NativeWindow {
    window: Retained<NSObject>, // NSWindow, найденное после открытия главного окна.
    application: Retained<NSObject>, // NSApplication, которому принадлежит окно.
    _main_thread: MainThreadMarker, // Удерживает вызовы и освобождение ссылок на главном потоке.
}

impl NativeWindow {
    /// Находит основное окно в списке окон текущего приложения.
    pub(super) fn find(title: &str, main_thread: MainThreadMarker) -> Option<Self> {
        if title.is_empty() {
            return None;
        }
        // У окна Workspace свой заголовок. Берём только однозначное совпадение.
        unsafe {
            let application: Retained<NSObject> =
                msg_send_id![class!(NSApplication), sharedApplication];
            let windows: Retained<NSArray<NSObject>> = msg_send_id![&application, windows];
            let title = NSString::from_str(title);
            let mut matches = (0..windows.len())
                .filter_map(|index| windows.get_retained(index))
                .filter(|window| {
                    let caption: Retained<NSString> = msg_send_id![&**window, title];
                    *caption == *title
                });
            let window = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            Some(Self {
                window,
                application,
                _main_thread: main_thread,
            })
        }
    }

    /// Проверяет, что окно показано и находится в обычном режиме.
    pub(super) fn is_ordinary(&self) -> bool {
        unsafe {
            let app_hidden: Bool = msg_send![&self.application, isHidden];
            let visible: Bool = msg_send![&self.window, isVisible];
            let minimized: Bool = msg_send![&self.window, isMiniaturized];
            let zoomed: Bool = msg_send![&self.window, isZoomed];
            !app_hidden.as_bool() && visible.as_bool() && !minimized.as_bool() && !zoomed.as_bool()
        }
    }

    /// Выводит свёрнутое окно из Dock. Активацией фокуса владеет GPUI.
    pub(super) fn restore_from_dock(&self) {
        unsafe {
            let minimized: Bool = msg_send![&self.window, isMiniaturized];
            if minimized.as_bool() {
                let _: () = msg_send![&self.window, deminiaturize: std::ptr::null::<NSObject>()];
            }
        }
    }

    /// Показывает настоящие кнопки AppKit только над их областью в шапке.
    pub(super) fn observe_traffic_light_hover(&self) -> Option<TrafficLightHoverMonitor> {
        TrafficLightHoverMonitor::install(self)
    }
}

/// Держит hover-монитор, трекер мыши и обработчики полноэкранного режима.
pub(super) struct TrafficLightHoverMonitor {
    buttons: [Retained<NSObject>; 3], // Закрытие, сворачивание и масштабирование AppKit.
    original_alpha: [CGFloat; 3],     // Исходная прозрачность настоящих системных кнопок.
    tracking_view: Retained<NSObject>, // Супервью кнопок, на которой живёт зона наведения.
    tracking_area: Retained<NSObject>, // Зона объединяет кнопки и промежутки между ними.
    event_monitor: Retained<AnyObject>, // Локальный монитор enter и exit для этой области.
    center: Retained<NSNotificationCenter>, // Центр, который снимает полноэкранные наблюдатели.
    fullscreen_observers: [Retained<NSObject>; 2], // Возврат видимости AppKit при смене режима.
    _main_thread: MainThreadMarker, // AppKit устанавливает и снимает наблюдатели на главном потоке.
}

impl TrafficLightHoverMonitor {
    /// Привязывает область к реальным кнопкам окна и возвращает владение всеми подписками.
    fn install(window: &NativeWindow) -> Option<Self> {
        let main_thread = MainThreadMarker::new()?;
        unsafe {
            // Значения NSWindowCloseButton, NSWindowMiniaturizeButton и NSWindowZoomButton.
            let buttons: [Retained<NSObject>; 3] = [0usize, 1, 2]
                .map(|button| -> Option<Retained<NSObject>> {
                    msg_send_id![&*window.window, standardWindowButton: button]
                })
                .into_iter()
                .collect::<Option<Vec<_>>>()?
                .try_into()
                .ok()?;
            let tracking_view: Option<Retained<NSObject>> = msg_send_id![&*buttons[0], superview];
            let tracking_view = tracking_view?;

            // Конвертация берёт реальные границы кнопок даже при разных супервью.
            let rects: [NSRect; 3] = buttons.clone().map(|button| {
                let bounds: NSRect = msg_send![&*button, bounds];
                msg_send![&*button, convertRect: bounds toView: &*tracking_view]
            });
            let left = rects
                .iter()
                .map(|rect| rect.origin.x)
                .fold(f64::INFINITY, f64::min)
                - 10.0;
            let bottom = rects
                .iter()
                .map(|rect| rect.origin.y)
                .fold(f64::INFINITY, f64::min)
                - 4.0;
            let right = rects
                .iter()
                .map(|rect| rect.origin.x + rect.size.width)
                .fold(f64::NEG_INFINITY, f64::max)
                + 10.0;
            let top = rects
                .iter()
                .map(|rect| rect.origin.y + rect.size.height)
                .fold(f64::NEG_INFINITY, f64::max)
                + 4.0;
            let tracking_rect = NSRect::new(
                NSPoint::new(left, bottom),
                NSSize::new(right - left, top - bottom),
            );

            // NSTrackingArea is dynamically sent because this crate does not enable its wrapper feature.
            let allocated: Allocated<NSObject> = msg_send_id![class!(NSTrackingArea), alloc];
            let tracking_area: Retained<NSObject> = msg_send_id![
                allocated,
                initWithRect: tracking_rect
                options: 0x81usize
                owner: &*tracking_view
                userInfo: std::ptr::null::<NSObject>()
            ];

            let is_fullscreen = Rc::new(Cell::new(window_is_fullscreen(&window.window)));
            let original_alpha = buttons.clone().map(|button| {
                let alpha: CGFloat = msg_send![&*button, alphaValue];
                alpha
            });
            let is_hovered = Rc::new(Cell::new(false));

            let event_buttons = buttons.clone();
            let event_hovered = is_hovered.clone();
            let event_fullscreen = is_fullscreen.clone();
            let event_tracking_area = tracking_area.clone();
            let window_number: isize = msg_send![&*window.window, windowNumber];
            let callback = RcBlock::new(move |event: NonNull<NSEvent>| {
                let event_ref = unsafe { event.as_ref() };
                let event_window = unsafe { event_ref.windowNumber() };
                let event_area: Option<Retained<NSObject>> =
                    unsafe { msg_send_id![event_ref, trackingArea] };
                let belongs_to_buttons = event_area.is_some_and(|event_area| {
                    let same_area: Bool =
                        unsafe { msg_send![&*event_area, isEqual: &*event_tracking_area] };
                    same_area.as_bool()
                });
                if event_window == window_number && belongs_to_buttons {
                    let entered = unsafe { event_ref.r#type() } == unsafe { NSMouseEntered };
                    let exited = unsafe { event_ref.r#type() } == unsafe { NSMouseExited };
                    if entered || exited {
                        if event_hovered.replace(entered) != entered {
                            if !event_fullscreen.get() {
                                log::debug!(
                                    "event=workspace_window_controls_hover visible={entered}"
                                );
                                set_button_alpha(&event_buttons, if entered { 1.0 } else { 0.0 });
                            }
                        }
                    }
                }
                event.as_ptr()
            });
            let event_monitor = NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSMouseEnteredMask | NSMouseExitedMask,
                &callback,
            )?;

            // Сначала регистрируем монитор, чтобы при его отказе не оставить скрытые кнопки.
            let _: () = msg_send![&*tracking_view, addTrackingArea: &*tracking_area];
            if !is_fullscreen.get() {
                set_button_alpha(&buttons, 0.0);
            }

            let center = NSNotificationCenter::defaultCenter();
            let enter_buttons = buttons.clone();
            let enter_fullscreen = is_fullscreen.clone();
            let enter_hovered = is_hovered.clone();
            let enter_callback = RcBlock::new(move |_: NonNull<NSNotification>| {
                enter_fullscreen.set(true);
                enter_hovered.set(false);
                set_button_alpha(&enter_buttons, 1.0);
            });
            let enter_observer = center.addObserverForName_object_queue_usingBlock(
                Some(unsafe { NSWindowDidEnterFullScreenNotification }),
                Some(&*window.window),
                None,
                &enter_callback,
            );

            let exit_buttons = buttons.clone();
            let exit_hovered = is_hovered.clone();
            let exit_fullscreen = is_fullscreen.clone();
            let exit_callback = RcBlock::new(move |_: NonNull<NSNotification>| {
                exit_fullscreen.set(false);
                set_button_alpha(&exit_buttons, if exit_hovered.get() { 1.0 } else { 0.0 });
            });
            let exit_observer = center.addObserverForName_object_queue_usingBlock(
                Some(unsafe { NSWindowDidExitFullScreenNotification }),
                Some(&*window.window),
                None,
                &exit_callback,
            );

            Some(Self {
                buttons,
                original_alpha,
                tracking_view,
                tracking_area,
                event_monitor,
                center,
                fullscreen_observers: [enter_observer, exit_observer],
                _main_thread: main_thread,
            })
        }
    }
}

impl Drop for TrafficLightHoverMonitor {
    /// Снимает подписки и возвращает кнопкам их исходное состояние.
    fn drop(&mut self) {
        unsafe {
            NSEvent::removeMonitor(&self.event_monitor);
            for observer in &self.fullscreen_observers {
                self.center.removeObserver(&**observer);
            }
            let _: () = msg_send![&*self.tracking_view, removeTrackingArea: &*self.tracking_area];
            for (button, alpha) in self.buttons.iter().zip(self.original_alpha) {
                let _: () = msg_send![&**button, setAlphaValue: alpha];
            }
        }
    }
}

/// Возвращает альфа-канал всем трём штатным кнопкам AppKit.
fn set_button_alpha(buttons: &[Retained<NSObject>; 3], alpha: CGFloat) {
    for button in buttons {
        let _: () = unsafe { msg_send![&**button, setAlphaValue: alpha] };
    }
}

/// Проверяет полноэкранный бит AppKit, не вызывая GPUI из обработчика ОС.
fn window_is_fullscreen(window: &NSObject) -> bool {
    let style_mask: usize = unsafe { msg_send![window, styleMask] };
    style_mask & (1 << 14) != 0
}
