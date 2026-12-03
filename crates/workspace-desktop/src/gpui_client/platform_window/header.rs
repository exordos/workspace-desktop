//! Подключает оформление ОС к верхней панели главного окна и отдельным экранам.

use gpui::{App, Div, Pixels, Window, div, prelude::*, px};

use super::{WINDOW_TITLE, WindowPlatform};
use crate::gpui_client::ui::{Palette, TextRole, label};

#[cfg(all(test, feature = "gpui-test"))]
#[path = "header/tests.rs"]
mod tests;

/// Место для оконных кнопок и нарисованные приложением кнопки, если они нужны.
pub(in crate::gpui_client) struct WindowHeader {
    pub leading: Pixels,       // Ширина слева под нативные кнопки macOS.
    pub trailing: Pixels,      // Ширина справа под кнопки Windows или Linux.
    pub frame_inset: Pixels,   // Суммарная ширина краёв, занятая ручками ресайза.
    pub controls: Option<Div>, // Кнопки Windows или Linux, нарисованные GPUI.
}

/// Хранит указатель и область фокуса группы оконных кнопок.
#[cfg(any(
    target_os = "linux",
    target_os = "windows",
    all(test, feature = "gpui-test")
))]
struct WindowControlFocus {
    hovered: bool,            // Указатель находится над правой зоной.
    group: gpui::FocusHandle, // Содержит фокус любой из оконных кнопок.
}

impl WindowHeader {
    /// Возвращает место, которое нужно оставить под кнопки окна слева и справа.
    pub(in crate::gpui_client) fn control_insets(window: &Window, app: &App) -> (Pixels, Pixels) {
        if !is_main_window(window, app) || window.is_fullscreen() {
            return (px(0.), px(0.));
        }

        #[cfg(target_os = "macos")]
        {
            (px(76.), px(0.))
        }
        #[cfg(target_os = "windows")]
        {
            (px(0.), px(super::windows_frame::CONTROL_WIDTH))
        }
        #[cfg(target_os = "linux")]
        {
            let trailing = if matches!(
                window.window_decorations(),
                gpui::Decorations::Client { .. }
            ) {
                super::wayland_frame::CONTROL_WIDTH
            } else {
                0.
            };
            (px(0.), px(trailing))
        }
    }

    /// Подключает оформление только к рабочему окну вне полноэкранного режима.
    pub(in crate::gpui_client) fn for_window(
        window: &mut Window,
        app: &mut App,
        palette: Palette,
    ) -> Option<Self> {
        let (leading, trailing) = Self::control_insets(window, app);
        if leading == px(0.) && trailing == px(0.) {
            return None;
        }

        #[cfg(target_os = "macos")]
        {
            let _ = palette;
            Some(Self {
                leading,
                trailing,
                frame_inset: px(0.),
                controls: None,
            })
        }

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let language = crate::gpui_client::preferences::Preferences::read(app).language;

        #[cfg(target_os = "windows")]
        {
            let maximized = window.is_maximized();
            Some(Self {
                leading,
                trailing,
                frame_inset: px(0.),
                controls: Some(Self::hover_controls(trailing, window, app, |visible| {
                    super::windows_frame::controls(palette, language, maximized, visible)
                })),
            })
        }

        #[cfg(target_os = "linux")]
        {
            let supported = window.window_controls();
            let maximized = window.is_maximized();
            Some(Self {
                leading,
                trailing,
                frame_inset: super::wayland_frame::horizontal_inset(window),
                controls: Some(Self::hover_controls(trailing, window, app, |visible| {
                    super::wayland_frame::controls(palette, language, supported, maximized, visible)
                })),
            })
        }
    }

    /// Показывает оконные кнопки, пока над группой указатель или внутри неё фокус.
    #[cfg(any(
        target_os = "linux",
        target_os = "windows",
        all(test, feature = "gpui-test")
    ))]
    fn hover_controls(
        width: Pixels,
        window: &mut Window,
        app: &mut App,
        controls: impl FnOnce(bool) -> Div,
    ) -> Div {
        let state =
            window.use_keyed_state("window-control-hover", app, |_, cx| WindowControlFocus {
                hovered: false,
                group: cx.focus_handle().tab_stop(false),
            });
        let focus = state.read(app).group.clone();
        let show = state.read(app).hovered || focus.contains_focused(window, app);
        div().w(width).h_full().flex_none().child(
            div()
                .id("window-control-hover-region")
                .debug_selector(|| "window-control-hover-region".into())
                .size_full()
                .flex()
                .items_center()
                .justify_end()
                .track_focus(&focus)
                .on_hover(move |inside, _, app| {
                    state.update(app, |state, cx| {
                        state.hovered = *inside;
                        cx.notify();
                    });
                })
                // Прозрачные кнопки остаются в обходе Tab. Клик в скрытой зоне не переносит фокус.
                .when(!show, |region| {
                    region.capture_any_mouse_down(|_, window, _| window.prevent_default())
                })
                .child(controls(show).when(!show, |controls| controls.opacity(0.))),
        )
    }

    /// Показывает заголовок и оконные кнопки на экранах без панели разделов.
    pub(in crate::gpui_client) fn standalone(
        window: &mut Window,
        app: &mut App,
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
