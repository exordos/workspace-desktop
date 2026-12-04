//! Рисует кнопки управления окном в правой части шапки Windows.
//! Их hit-test области GPUI передаёт оконной системе, сохраняя системные действия и Snap Layouts.

use gpui::{
    ClickEvent, Div, MouseButton, SharedString, Stateful, Window, WindowControlArea, div,
    prelude::*, px,
};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, WM_SYSCOMMAND,
};

use crate::gpui_client::{
    Language,
    ui::{Palette, activate_click},
};

/// Ширина трёх стандартных кнопок окна Windows: по 46 пикселей на каждую.
pub(in crate::gpui_client) const CONTROL_WIDTH: f32 = 138.;

const BUTTON_WIDTH: f32 = 46.;
const BUTTON_HEIGHT: f32 = 32.;

/// Рисует кнопки сворачивания, разворачивания и закрытия в системном порядке Windows.
/// Нажатие мышью, Enter и пробел передают Windows одну и ту же команду.
pub(in crate::gpui_client) fn controls(
    palette: Palette,
    language: Language,
    maximized: bool,
    visible: bool,
) -> Div {
    div()
        .flex_none()
        .w(px(CONTROL_WIDTH))
        .h(px(BUTTON_HEIGHT))
        .flex()
        .items_center()
        .child(control_button(
            "windows-window-minimize",
            WindowControlArea::Min,
            language.tr("desktop.window.minimize"),
            palette,
            visible,
            ControlGlyph::Minimize,
        ))
        .child(control_button(
            "windows-window-maximize",
            WindowControlArea::Max,
            language.tr(if maximized {
                "desktop.window.restore"
            } else {
                "desktop.window.maximize"
            }),
            palette,
            visible,
            if maximized {
                ControlGlyph::Restore
            } else {
                ControlGlyph::Maximize
            },
        ))
        .child(control_button(
            "windows-window-close",
            WindowControlArea::Close,
            language.tr("desktop.window.close"),
            palette,
            visible,
            ControlGlyph::Close,
        ))
}

/// Создаёт видимую кнопку, чья прямоугольная область становится системной кнопкой окна.
fn control_button(
    id: &'static str,
    area: WindowControlArea,
    label: &'static str,
    palette: Palette,
    visible: bool,
    glyph: ControlGlyph,
) -> Stateful<Div> {
    let close = area == WindowControlArea::Close;
    let button = div()
        .id(id)
        .when(visible, |button| button.window_control_area(area))
        .flex_none()
        .w(px(BUTTON_WIDTH))
        .h(px(BUTTON_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(gpui::transparent_black())
        .text_color(palette.text)
        .hover(move |style| {
            if close {
                style
                    .bg(gpui::rgb(0xC42B1C))
                    .text_color(gpui::rgb(0xFFFFFF))
            } else {
                style.bg(palette.card_hover)
            }
        })
        .when(visible, |button| {
            button.tooltip(move |_, app| {
                crate::gpui_client::ui::popup::tooltip(palette, SharedString::from(label), app)
            })
        })
        .child(glyph.render(palette.text));
    activate_click(button, None, palette, move |event, window, _| {
        // GPUI переносит фокус при нажатии и считает системное событие мыши обработанным.
        // Область кнопки нужна Windows для Snap Layouts, а команду отправляет этот обработчик.
        let activate = match event {
            ClickEvent::Mouse(click) => visible && click.up.button == MouseButton::Left,
            ClickEvent::Keyboard(_) => true,
        };
        if activate {
            send_window_command(window, area);
        }
    })
}

/// Передаёт действие Windows, включая восстановление размера и штатное закрытие.
fn send_window_command(window: &Window, area: WindowControlArea) {
    let command = match area {
        WindowControlArea::Min => SC_MINIMIZE,
        WindowControlArea::Max if window.is_maximized() => SC_RESTORE,
        WindowControlArea::Max => SC_MAXIMIZE,
        WindowControlArea::Close => SC_CLOSE,
        WindowControlArea::Drag => return,
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::Win32(handle) = handle.as_raw() {
        // HWND принадлежит текущему окну. Windows обработает команду после текущего события ввода.
        let posted =
            unsafe { PostMessageW(handle.hwnd.get() as _, WM_SYSCOMMAND, command as usize, 0) }
                != 0;
        log::debug!("event=workspace_window_command command={command:#x} posted={posted}");
    }
}

/// Видимый символ стандартного действия окна.
#[derive(Clone, Copy)]
enum ControlGlyph {
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl ControlGlyph {
    /// Рисует символ без внешнего ресурса, чтобы frame не зависел от набора продуктовых иконок.
    fn render(self, color: gpui::Hsla) -> Div {
        match self {
            Self::Minimize => div().w(px(10.)).h(px(1.)).bg(color),
            Self::Maximize => div().w(px(10.)).h(px(10.)).border_1().border_color(color),
            Self::Restore => div()
                .relative()
                .w(px(13.))
                .h(px(13.))
                .child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .right(px(1.))
                        .w(px(9.))
                        .h(px(9.))
                        .border_1()
                        .border_color(color)
                        .bg(gpui::transparent_black()),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(1.))
                        .bottom(px(1.))
                        .w(px(9.))
                        .h(px(9.))
                        .border_1()
                        .border_color(color)
                        .bg(gpui::transparent_black()),
                ),
            Self::Close => div().text_size(px(18.)).line_height(px(18.)).child("×"),
        }
    }
}

/// Возвращает свободную область шапки, которую Windows считает системной строкой заголовка.
pub(in crate::gpui_client) fn drag_area() -> Div {
    // Фокус элементов под шапкой не должен перехватывать системное перетаскивание и двойной клик.
    div()
        .block_mouse_except_scroll()
        .window_control_area(WindowControlArea::Drag)
}
