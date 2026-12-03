//! Подключает оформление ОС к верхней панели главного окна и отдельным экранам.

use gpui::{App, Div, Pixels, Window, div, prelude::*, px};

use super::{WINDOW_TITLE, WindowPlatform};
use crate::gpui_client::ui::{Palette, TextRole, label};

/// Место для оконных кнопок и нарисованные приложением кнопки, если они нужны.
pub(in crate::gpui_client) struct WindowHeader {
    pub leading: Pixels,       // Ширина слева под нативные кнопки macOS.
    pub trailing: Pixels,      // Ширина справа под кнопки Windows или Linux.
    pub frame_inset: Pixels,   // Суммарная ширина краёв, занятая ручками ресайза.
    pub controls: Option<Div>, // Кнопки Windows или Linux, нарисованные GPUI.
}

impl WindowHeader {
    /// Подключает оформление только к рабочему окну вне полноэкранного режима.
    pub(in crate::gpui_client) fn for_window(
        window: &Window,
        app: &App,
        palette: Palette,
    ) -> Option<Self> {
        if !is_main_window(window, app) || window.is_fullscreen() {
            return None;
        }

        #[cfg(target_os = "macos")]
        {
            let _ = palette;
            Some(Self {
                leading: px(76.),
                trailing: px(0.),
                frame_inset: px(0.),
                controls: None,
            })
        }

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let language = crate::gpui_client::preferences::Preferences::read(app).language;

        #[cfg(target_os = "windows")]
        {
            Some(Self {
                leading: px(0.),
                trailing: px(super::windows_frame::CONTROL_WIDTH),
                frame_inset: px(0.),
                controls: Some(super::windows_frame::controls(palette, language, window)),
            })
        }

        #[cfg(target_os = "linux")]
        {
            let controls = super::wayland_frame::controls(palette, language, window)?;
            Some(Self {
                leading: px(0.),
                trailing: px(super::wayland_frame::CONTROL_WIDTH),
                frame_inset: super::wayland_frame::horizontal_inset(window),
                controls: Some(controls),
            })
        }
    }

    /// Показывает заголовок и оконные кнопки на экранах без панели разделов.
    pub(in crate::gpui_client) fn standalone(
        window: &Window,
        app: &App,
        palette: Palette,
    ) -> Option<Div> {
        let header = Self::for_window(window, app, palette)?;
        Some(
            div()
                .w_full()
                .h(px(36.))
                .flex_none()
                .flex()
                .items_center()
                .pl(header.leading)
                .bg(palette.surface)
                .child(
                    Self::drag_area()
                        .flex_1()
                        .h_full()
                        .flex()
                        .items_center()
                        .px_3()
                        .child(label(palette, TextRole::Caption, WINDOW_TITLE)),
                )
                .children(header.controls),
        )
    }

    /// Выделяет свободную область, за которую система может перемещать окно.
    pub(in crate::gpui_client) fn drag_area() -> Div {
        #[cfg(target_os = "macos")]
        {
            div()
        }
        #[cfg(target_os = "windows")]
        {
            super::windows_frame::drag_area()
        }
        #[cfg(target_os = "linux")]
        {
            super::wayland_frame::drag_area()
        }
    }

    /// Добавляет ручки изменения размера, когда рамку окна рисует Workspace.
    pub(in crate::gpui_client) fn frame(root: Div, window: &Window, app: &App) -> Div {
        #[cfg(target_os = "linux")]
        if is_main_window(window, app) {
            return super::wayland_frame::decorate(root, Palette::for_window(window, app), window);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (window, app);
        root
    }
}

/// Отличает главное окно от примеров и отдельных окон компонентов.
fn is_main_window(window: &Window, app: &App) -> bool {
    app.try_global::<WindowPlatform>()
        .is_some_and(|platform| platform.window == window.window_handle())
}
