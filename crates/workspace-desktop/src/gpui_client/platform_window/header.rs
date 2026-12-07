//! Рисует системную полосу над содержимым главного окна и подключает рамку Linux.

use gpui::{App, Div, Pixels, Window, deferred, div, prelude::*, px};

use super::WindowPlatform;
use crate::gpui_client::ui::Palette;

#[cfg(all(test, feature = "gpui-test"))]
#[path = "header/tests.rs"]
mod tests;

/// Связывает полосу главного окна с оформлением и действиями оконной системы.
pub(in crate::gpui_client) struct WindowHeader;

impl WindowHeader {
    /// Возвращает высоту полосы внутри окна, с учётом полноэкранного режима и рамки Linux.
    pub(in crate::gpui_client) fn height(window: &Window, app: &App) -> Option<Pixels> {
        if !is_main_window(window, app) || window.is_fullscreen() {
            return None;
        }

        #[cfg(target_os = "macos")]
        {
            Some(px(28.))
        }
        #[cfg(target_os = "windows")]
        {
            Some(px(super::windows_frame::BUTTON_HEIGHT))
        }
        #[cfg(target_os = "linux")]
        {
            matches!(
                window.window_decorations(),
                gpui::Decorations::Client { .. }
            )
            .then(|| px(super::wayland_frame::HEADER_HEIGHT))
        }
    }

    /// Показывает полосу системного заголовка над любым экраном главного окна.
    pub(in crate::gpui_client) fn render(
        window: &Window,
        app: &App,
        palette: Palette,
    ) -> Option<Div> {
        let height = Self::height(window, app)?;

        #[cfg(target_os = "macos")]
        let row = Self::row(height, palette, div(), None);

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let language = crate::gpui_client::preferences::Preferences::read(app).language;

        #[cfg(target_os = "windows")]
        let row = Self::row(
            height,
            palette,
            super::windows_frame::drag_area(),
            Some(super::windows_frame::controls(
                palette,
                language,
                window.is_maximized(),
            )),
        );

        // Верхние 5 px входят в высоту полосы. Кнопки и область перетаскивания начинаются ниже.
        #[cfg(target_os = "linux")]
        let row = Self::row(
            height,
            palette,
            super::wayland_frame::drag_area(),
            Some(super::wayland_frame::controls(
                palette,
                language,
                window.window_controls(),
                window.is_maximized(),
            )),
        )
        .pt(px(super::wayland_frame::EDGE))
        .px(px(super::wayland_frame::CORNER));

        Some(row)
    }

    /// Размещает кнопки и область перетаскивания рядом, поверх внутренних оверлеев.
    fn row(height: Pixels, palette: Palette, drag_area: Div, controls: Option<Div>) -> Div {
        div()
            .debug_selector(|| "workspace-window-titlebar".into())
            .w_full()
            .h(height)
            .flex_none()
            .bg(palette.surface)
            .child(
                deferred(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .occlude()
                        .bg(palette.surface)
                        .child(drag_area.flex_1().h_full())
                        .children(controls),
                )
                .with_priority(6),
            )
    }

    /// Возвращает ширину, занятую линиями клиентской рамки по краям окна.
    pub(in crate::gpui_client) fn horizontal_frame_inset(window: &Window, app: &App) -> Pixels {
        #[cfg(target_os = "linux")]
        if is_main_window(window, app) {
            return super::wayland_frame::horizontal_inset(window);
        }
        let _ = (window, app);
        px(0.)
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
