//! Меняет большой и малый значки окна по теме системной оболочки Windows.
//! Здесь читается настройка ОС, обрабатываются сообщения окна и освобождаются значки.

use std::{
    cell::{Cell, RefCell},
    ptr::null_mut,
    rc::Rc,
};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        },
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                DestroyIcon, HICON, ICON_BIG, ICON_SMALL, IMAGE_ICON, LoadImageW, SM_CXICON,
                SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_DPICHANGED, WM_NCDESTROY,
                WM_SETICON, WM_SETTINGCHANGE, WM_SYSCOLORCHANGE, WM_THEMECHANGED,
            },
        },
    },
    w,
};

const ICON_SUBCLASS_ID: usize = 1;

/// Тема системной оболочки и номер её значка в Windows-ресурсах приложения.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IconTheme {
    Light = 1, // Основной значок EXE и светлый вариант окна.
    Dark = 2,  // Значок окна на тёмной подложке.
}

impl IconTheme {
    /// Выбирает светлый значок, если система не вернула значение темы.
    fn from_shell_setting(uses_light_theme: Option<u32>) -> Self {
        match uses_light_theme {
            Some(0) => Self::Dark,
            _ => Self::Light,
        }
    }
}

/// Держит загруженный значок, пока его использует окно.
struct OwnedIcon(HICON); // Дескриптор отдельной копии, которую освобождает приложение.

impl OwnedIcon {
    /// Загружает копию значка нужной темы и размера из ресурсов EXE.
    fn load(module: HINSTANCE, theme: IconTheme, width: i32, height: i32) -> Option<Self> {
        // Без LR_SHARED каждая копия соответствует запрошенному размеру.
        let icon = unsafe { LoadImageW(module, theme as usize as _, IMAGE_ICON, width, height, 0) };
        if icon.is_null() {
            return None;
        }
        Some(Self(icon))
    }
}

impl Drop for OwnedIcon {
    /// Освобождает копию после замены значков или уничтожения окна.
    fn drop(&mut self) {
        unsafe { DestroyIcon(self.0) };
    }
}

/// Хранит оба значка, которые сейчас установлены у окна.
struct WindowIcons {
    theme: IconTheme, // Тема оболочки на момент загрузки.
    dpi: u32,         // Плотность пикселей монитора окна.
    large: OwnedIcon, // Копия для крупного представления окна.
    small: OwnedIcon, // Копия для мелкого представления окна.
}

impl WindowIcons {
    /// Выбирает размеры значков по настройкам Windows для монитора окна.
    fn load(theme: IconTheme, dpi: u32) -> Option<Self> {
        // NULL запрашивает модуль главного исполняемого файла.
        let module = unsafe { GetModuleHandleW(null_mut()) };
        if module.is_null() {
            return None;
        }
        let (large_width, large_height, small_width, small_height) = unsafe {
            (
                GetSystemMetricsForDpi(SM_CXICON, dpi),
                GetSystemMetricsForDpi(SM_CYICON, dpi),
                GetSystemMetricsForDpi(SM_CXSMICON, dpi),
                GetSystemMetricsForDpi(SM_CYSMICON, dpi),
            )
        };
        Some(Self {
            theme,
            dpi,
            large: OwnedIcon::load(module, theme, large_width, large_height)?,
            small: OwnedIcon::load(module, theme, small_width, small_height)?,
        })
    }
}

/// Держит значки и следит за сообщениями одного окна на его потоке.
struct IconSwitcher {
    current: RefCell<Option<WindowIcons>>, // До первой успешной загрузки окно показывает значок класса.
    refreshing: Cell<bool>,                // Отсекает повторный вход из синхронного WM_SETICON.
    closed: Cell<bool>, // Сообщение WM_NCDESTROY может прийти во время обновления.
    read_theme: fn() -> IconTheme, // Настройка оболочки читается заново после её изменения.
}

impl IconSwitcher {
    /// Подключает обработчик один раз на потоке окна и сразу выставляет значки.
    fn install(hwnd: HWND, read_theme: fn() -> IconTheme) {
        let mut existing = 0;
        if unsafe { GetWindowSubclass(hwnd, Some(window_proc), ICON_SUBCLASS_ID, &mut existing) }
            != 0
        {
            return;
        }
        let switcher = Rc::new(Self {
            current: RefCell::new(None),
            refreshing: Cell::new(false),
            closed: Cell::new(false),
            read_theme,
        });
        // Дополнительная ссылка удерживает состояние до WM_NCDESTROY.
        let raw = Rc::into_raw(Rc::clone(&switcher));
        if unsafe { SetWindowSubclass(hwnd, Some(window_proc), ICON_SUBCLASS_ID, raw as usize) }
            == 0
        {
            unsafe { drop(Rc::from_raw(raw)) };
            log::warn!("event=workspace_windows_icon_subclass_failed");
            return;
        }
        switcher.refresh(hwnd);
    }

    /// Обновляет значки при изменении выбранной темы или плотности монитора.
    fn refresh(&self, hwnd: HWND) {
        if self.closed.get() || self.refreshing.replace(true) {
            return;
        }
        self.update_icons(hwnd);
        self.refreshing.set(false);
    }

    /// Сначала загружает обе копии, чтобы окно всегда получало согласованную пару значков.
    fn update_icons(&self, hwnd: HWND) {
        let theme = (self.read_theme)();
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        if self
            .current
            .borrow()
            .as_ref()
            .is_some_and(|icons| icons.theme == theme && icons.dpi == dpi)
        {
            return;
        }
        let Some(icons) = WindowIcons::load(theme, dpi) else {
            log::warn!(
                "event=workspace_windows_icon_load_failed resource={}",
                theme as u32
            );
            return;
        };

        // Windows может вызвать тот же обработчик из SendMessageW, поэтому обращаемся к current после вызовов.
        unsafe { SendMessageW(hwnd, WM_SETICON, ICON_BIG as _, icons.large.0 as _) };
        if !self.closed.get() {
            unsafe { SendMessageW(hwnd, WM_SETICON, ICON_SMALL as _, icons.small.0 as _) };
            drop(self.current.replace(Some(icons)));
        }
    }
}

/// Подключает значки к реальному окну GPUI, используя системное оформление.
pub(super) fn install(window: &mut gpui::Window, _app: &mut gpui::App) {
    // Тестовый бэкенд GPUI не предоставляет HWND.
    if cfg!(test) {
        return;
    }
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::Win32(handle) = handle.as_raw() {
        IconSwitcher::install(handle.hwnd.get() as HWND, system_shell_theme);
    }
}

/// Читает режим панели задач и других системных элементов Windows из настроек текущего пользователя.
fn system_shell_theme() -> IconTheme {
    let mut value = 0u32;
    let mut length = size_of::<u32>() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut length,
        )
    };
    IconTheme::from_shell_setting((result == ERROR_SUCCESS).then_some(value))
}

/// Передаёт сообщения GPUI и обновляет значки после изменения настроек Windows.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let raw = data as *const IconSwitcher;
    match message {
        WM_NCDESTROY => {
            // Состояние остаётся живым, пока остальные обработчики завершают уничтожение окна.
            let switcher = unsafe { Rc::from_raw(raw) };
            switcher.closed.set(true);
            unsafe { RemoveWindowSubclass(hwnd, Some(window_proc), id) };
            unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE | WM_DPICHANGED => {
            // Обычный обработчик может закрыть окно. Своя ссылка удерживает данные до выхода.
            unsafe { Rc::increment_strong_count(raw) };
            let switcher = unsafe { Rc::from_raw(raw) };
            let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
            switcher.refresh(hwnd);
            result
        }
        _ => unsafe { DefSubclassProc(hwnd, message, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::IconTheme;

    /// Проверяет оба режима и случай, когда Windows не вернула значение темы.
    #[test]
    fn selects_icon_from_shell_preference() {
        assert_eq!(IconTheme::from_shell_setting(Some(0)) as usize, 2);
        assert_eq!(IconTheme::from_shell_setting(Some(1)) as usize, 1);
        assert_eq!(IconTheme::from_shell_setting(None) as usize, 1);
    }
}
