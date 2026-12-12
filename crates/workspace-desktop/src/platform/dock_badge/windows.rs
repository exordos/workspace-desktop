//! Устанавливает индикатор на кнопку Windows. Здесь подключение окна, ожидание
//! панели задач и отправка значка через COM. Пиксели значка рисует модуль icon.

mod icon;

use std::cell::{Cell, RefCell};
use std::num::NonZeroIsize;
use std::rc::Rc;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::HICON;
use windows::core::{PCWSTR, w};
use windows_sys::Win32::Foundation::{HWND as RawHwnd, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, WM_NCDESTROY};

use super::BadgeState;
use super::taskbar_state::{TaskbarBadge, TaskbarState};

/// Владеет подпиской главного окна и хранит последнее состояние от оболочки.
#[derive(Default)]
pub(crate) struct DockBadge {
    window: Rc<WindowBadge>, // Общее состояние оболочки и обработчика сообщений окна.
}

impl DockBadge {
    /// Подключает обработчик к главному HWND до первого показа окна на потоке GPUI.
    pub(crate) fn attach(&mut self, hwnd: NonZeroIsize) {
        let hwnd = hwnd.get() as RawHwnd;
        if !self.window.hwnd.get().is_null() {
            return;
        }
        // Windows даёт один и тот же идентификатор сообщения приложению и Explorer.
        let ready_message = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated").as_ptr()) };
        if ready_message == 0 {
            log::warn!(
                "event=workspace_windows_taskbar_register_failed error={}",
                windows::core::Error::from_win32()
            );
            return;
        }
        self.window.ready_message.set(ready_message);
        self.window.hwnd.set(hwnd);
        // Подписка владеет отдельной ссылкой до удаления обработчика или уничтожения HWND.
        let reference = Rc::into_raw(Rc::clone(&self.window)) as usize;
        let installed = unsafe { SetWindowSubclass(hwnd, Some(window_proc), reference, reference) };
        if installed == 0 {
            self.window.hwnd.set(std::ptr::null_mut());
            // Windows не сохранила переданную ссылку.
            unsafe { drop(Rc::from_raw(reference as *const WindowBadge)) };
            log::warn!("event=workspace_windows_taskbar_attach_failed");
        }
    }

    /// Обновляет желаемый значок. До готовности кнопки храним только последнее состояние.
    pub(crate) fn set_with_description(&mut self, state: BadgeState, description: &str) {
        self.window.state.borrow_mut().set(state, description);
        self.window.apply();
    }

    /// Возвращает последнее состояние для проверки сигналов оболочки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn state(&self) -> BadgeState {
        self.window.state.borrow().desired_state()
    }
}

impl Drop for DockBadge {
    /// Снимает значок до отсоединения от ещё открытого окна.
    fn drop(&mut self) {
        self.set_with_description(BadgeState::Hidden, "");
        self.window.detach();
    }
}

/// Данные подписки и COM. Тип Rc оставляет их на потоке окна.
#[derive(Default)]
struct WindowBadge {
    hwnd: Cell<RawHwnd>,                  // Главное окно, null после отсоединения.
    ready_message: Cell<u32>,             // Номер сообщения TaskbarButtonCreated.
    generation: Cell<u64>,                // Версия кнопки. Explorer может создать её заново.
    applying: Cell<bool>,                 // COM может обработать новое сообщение во время вызова.
    state: RefCell<TaskbarState>,         // Желаемый значок и последний успешный запрос.
    taskbar: Cell<Option<ITaskbarList3>>, // COM-объект для текущей кнопки.
}

impl WindowBadge {
    /// Обновляет или снимает значок, когда кнопка существует и запрос ещё не применён.
    fn apply(&self) {
        if self.applying.replace(true) {
            return;
        }

        loop {
            let Some(badge) = self.state.borrow().pending().cloned() else {
                break;
            };
            let hwnd = self.hwnd.get();
            let generation = self.generation.get();
            // Не удерживаем заимствование во время COM-вызова. Он может вызвать обработчик окна.
            let result = self.taskbar.take().map_or_else(create_taskbar, Ok);
            if self.generation.get() != generation {
                continue;
            }
            let result = result.and_then(|taskbar| {
                apply_overlay(&taskbar, HWND(hwnd), &badge)?;
                Ok(taskbar)
            });
            if self.generation.get() != generation {
                continue;
            }

            match result {
                Ok(taskbar) => {
                    self.taskbar.set(Some(taskbar));
                    self.state.borrow_mut().mark_applied(badge);
                    log::debug!("event=workspace_windows_taskbar_overlay_applied");
                }
                Err(error) => {
                    log::warn!("event=workspace_windows_taskbar_overlay_failed error={error}");
                    // Новый запрос, полученный во время вызова, ещё можно применить.
                    // Тот же запрос повторим при следующем обновлении оболочки.
                    if self.state.borrow().pending() == Some(&badge) {
                        break;
                    }
                }
            }
        }

        self.applying.set(false);
    }

    /// Забывает прежнюю кнопку и её COM-объект, чтобы применить значок после запуска Explorer.
    fn button_created(&self) {
        log::debug!("event=workspace_windows_taskbar_button_created");
        self.state.borrow_mut().button_created();
        self.next_generation();
        self.apply();
    }

    /// Убирает обработчик при завершении работы.
    fn detach(self: &Rc<Self>) {
        let hwnd = self.hwnd.get();
        if !hwnd.is_null() {
            self.remove_subclass(hwnd, false);
        }
    }

    /// Убирает обработчик и его ссылку. При уничтожении окна подписка больше не нужна.
    fn remove_subclass(self: &Rc<Self>, hwnd: RawHwnd, destroying: bool) {
        let attached = self.hwnd.get() == hwnd;
        if attached {
            self.hwnd.set(std::ptr::null_mut());
            self.state.borrow_mut().button_removed();
        }
        let pointer = Rc::as_ptr(self);
        // При ошибке явного снятия ссылка остаётся у обработчика до WM_NCDESTROY.
        let removed = unsafe { RemoveWindowSubclass(hwnd, Some(window_proc), pointer as usize) };
        if removed != 0 || destroying {
            unsafe { drop(Rc::from_raw(pointer)) };
        }
        if attached {
            self.next_generation();
        }
    }

    /// Сбрасывает привязанный к прежней кнопке COM-объект и помечает выполняющийся запрос устаревшим.
    fn next_generation(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        drop(self.taskbar.take());
    }
}

/// Перехватывает готовность кнопки и уничтожение HWND, остальные сообщения отдаёт GPUI.
unsafe extern "system" fn window_proc(
    hwnd: RawHwnd,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    reference: usize,
) -> LRESULT {
    let pointer = reference as *const WindowBadge;
    // Пока обработчик установлен, он владеет ссылкой. Чтение Cell не вызывает Windows.
    let ready_message = unsafe { (*pointer).ready_message.get() };
    if message != WM_NCDESTROY && message != ready_message {
        return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    }

    // Отдельная ссылка удерживает обработчик, даже если вызов Windows вложенно уничтожит окно.
    let window = unsafe {
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    };
    if message == WM_NCDESTROY {
        window.remove_subclass(hwnd, true);
        return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    }

    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    if window.hwnd.get() == hwnd {
        window.button_created();
    }
    result
}

/// Создаёт и инициализирует COM-объект для текущей кнопки панели задач.
fn create_taskbar() -> windows::core::Result<ITaskbarList3> {
    // GPUI уже инициализировал COM через OleInitialize на потоке окна.
    let taskbar: ITaskbarList3 =
        unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)? };
    unsafe { taskbar.HrInit()? };
    Ok(taskbar)
}

/// Передаёт Windows значок с текстом для средств доступности.
fn apply_overlay(
    taskbar: &ITaskbarList3,
    hwnd: HWND,
    badge: &TaskbarBadge,
) -> windows::core::Result<()> {
    let icon = icon::OverlayIcon::for_state(badge.state)?;
    let handle = icon.as_ref().map_or_else(HICON::default, |icon| icon.0);
    let description: Vec<u16> = badge.description.encode_utf16().chain([0]).collect();
    // Windows копирует значок. После вызова его дескриптор освобождает OverlayIcon.
    unsafe { taskbar.SetOverlayIcon(hwnd, handle, PCWSTR(description.as_ptr())) }
}
