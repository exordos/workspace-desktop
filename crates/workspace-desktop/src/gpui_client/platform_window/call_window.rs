//! Передаёт состояние миниатюризации конкретного окна звонка из AppKit в GPUI.
//! Подписка живёт вместе с окном, а возврат из Dock использует тот же дескриптор.

use std::ptr::NonNull;

use block2::RcBlock;
use gpui::Window;
use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSWindowDidDeminiaturizeNotification, NSWindowDidMiniaturizeNotification};
use objc2_foundation::{MainThreadMarker, NSNotification, NSNotificationCenter, NSObject};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tokio::sync::watch;

/// Держит уведомления окна до его закрытия.
pub(in crate::gpui_client) struct MinimizeObserver {
    center: Retained<NSNotificationCenter>, // Центр регистрации.
    observers: Vec<Retained<NSObject>>,     // Метки двух подписок.
    _main_thread: MainThreadMarker,         // Снимает подписки на главном потоке.
}

/// Возвращает NSWindow живого окна GPUI на главном потоке.
fn native_window(window: &Window) -> Option<NonNull<AnyObject>> {
    // Тестовая платформа GPUI не имеет NSView.
    if cfg!(test) || MainThreadMarker::new().is_none() {
        return None;
    }
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    let view = handle.ns_view.as_ptr().cast::<AnyObject>();
    let native: *mut AnyObject = unsafe { msg_send![view, window] };
    NonNull::new(native)
}

impl MinimizeObserver {
    /// Подписывается только на миниатюризацию и возврат указанного окна.
    pub(in crate::gpui_client) fn install(
        window: &Window,
    ) -> Option<(Self, watch::Receiver<bool>)> {
        let main_thread = MainThreadMarker::new()?;
        let native = native_window(window)?;
        // NSWindow принадлежит GPUI и живёт всё время регистрации наблюдателя.
        let native = unsafe { native.as_ref() };
        let initial: objc2::runtime::Bool = unsafe { msg_send![native, isMiniaturized] };
        let (state, receiver) = watch::channel(initial.as_bool());
        let center = unsafe { NSNotificationCenter::defaultCenter() };
        let minimized = RcBlock::new({
            let state = state.clone();
            move |_: NonNull<NSNotification>| {
                state.send_replace(true);
            }
        });
        let restored = RcBlock::new(move |_: NonNull<NSNotification>| {
            state.send_replace(false);
        });
        // Уведомления AppKit об этих окнах приходят на главном потоке.
        let observers = unsafe {
            vec![
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowDidMiniaturizeNotification),
                    Some(native),
                    None,
                    &minimized,
                ),
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowDidDeminiaturizeNotification),
                    Some(native),
                    None,
                    &restored,
                ),
            ]
        };
        Some((
            Self {
                center,
                observers,
                _main_thread: main_thread,
            },
            receiver,
        ))
    }
}

impl Drop for MinimizeObserver {
    /// Снимает обе регистрации до освобождения окна.
    fn drop(&mut self) {
        for observer in &self.observers {
            unsafe { self.center.removeObserver(observer) };
        }
    }
}

/// Возвращает окно из Dock перед активацией GPUI.
pub(in crate::gpui_client) fn restore(window: &Window) {
    if let Some(native) = native_window(window) {
        let native = unsafe { native.as_ref() };
        let minimized: objc2::runtime::Bool = unsafe { msg_send![native, isMiniaturized] };
        if minimized.as_bool() {
            let _: () = unsafe { msg_send![native, deminiaturize: std::ptr::null::<NSObject>()] };
        }
    }
}
