//! Рисует кнопки управления окном в правой части шапки Windows.
//! Их hit-test области GPUI передаёт оконной системе, сохраняя системные действия и Snap Layouts.

use gpui::{Div, SharedString, Stateful, Window, WindowControlArea, div, prelude::*, px};

use crate::gpui_client::{Language, ui::Palette};

/// Ширина трёх стандартных кнопок окна Windows: по 46 пикселей на каждую.
pub(in crate::gpui_client) const CONTROL_WIDTH: f32 = 138.;

const BUTTON_WIDTH: f32 = 46.;
const BUTTON_HEIGHT: f32 = 32.;

/// Рисует кнопки сворачивания, разворачивания и закрытия в системном порядке Windows.
/// Нативная область GPUI обрабатывает действия, поэтому здесь нет второго обработчика клика.
pub(in crate::gpui_client) fn controls(
    palette: Palette,
    language: Language,
    window: &Window,
) -> Div {
    if window.is_fullscreen() {
        return div().w(px(0.));
    }

    let maximized = window.is_maximized();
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
            ControlGlyph::Minimize,
        ))
        .child(control_button(
            if maximized {
                "windows-window-restore"
            } else {
                "windows-window-maximize"
            },
            WindowControlArea::Max,
            language.tr(if maximized {
                "desktop.window.restore"
            } else {
                "desktop.window.maximize"
            }),
            palette,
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
            ControlGlyph::Close,
        ))
}

/// Создаёт видимую кнопку, чья прямоугольная область становится системной кнопкой окна.
fn control_button(
    id: &'static str,
    area: WindowControlArea,
    label: &'static str,
    palette: Palette,
    glyph: ControlGlyph,
) -> Stateful<Div> {
    let close = area == WindowControlArea::Close;
    div()
        .id(id)
        .window_control_area(area)
        .flex_none()
        .w(px(BUTTON_WIDTH))
        .h(px(BUTTON_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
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
        .tooltip(move |_, app| {
            crate::gpui_client::ui::popup::tooltip(palette, SharedString::from(label), app)
        })
        .child(glyph.render(palette.text))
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
    div().window_control_area(WindowControlArea::Drag)
}
