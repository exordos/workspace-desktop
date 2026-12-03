//! Добавляет простые элементы управления и зоны изменения размера для рамки окна Linux.
//! Контролы используют системные действия GPUI, а пустая область шапки начинает перенос окна.

use gpui::{
    CursorStyle, Decorations, Div, MouseButton, Pixels, ResizeEdge, Tiling, Window, WindowControls,
    div, prelude::*, px, rgb,
};

use super::super::{
    i18n::Language,
    ui::{Icon, Palette, activate_click, popup::tooltip},
};

/// Ширина трёх кнопок окна с промежутками, зарезервированная верхней панелью.
pub(in crate::gpui_client) const CONTROL_WIDTH: f32 = 108.;

const CONTROL_SIZE: f32 = 32.;
const CONTROL_GAP: f32 = 4.;
const EDGE: f32 = 5.;
const CORNER: f32 = 9.;

/// Возвращает суммарную ширину левой и правой линий рамки.
pub(in crate::gpui_client) fn horizontal_inset(window: &Window) -> Pixels {
    if matches!(window.window_decorations(), Decorations::Client { .. }) && !window.is_fullscreen()
    {
        px(2.)
    } else {
        px(0.)
    }
}

/// Добавляет видимую рамку и тонкие зоны изменения размера вокруг содержимого.
pub(in crate::gpui_client) fn decorate(root: Div, palette: Palette, window: &Window) -> Div {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return root;
    };
    if window.is_fullscreen() {
        return root;
    }

    let root = root
        .relative()
        .border_1()
        .border_color(palette.border)
        .when(resize_enabled(ResizeEdge::Top, tiling), |root| {
            root.child(
                resize_zone("resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                    .top_0()
                    .left(px(CORNER))
                    .right(px(CORNER))
                    .h(px(EDGE)),
            )
        })
        .when(resize_enabled(ResizeEdge::Bottom, tiling), |root| {
            root.child(
                resize_zone(
                    "resize-bottom",
                    ResizeEdge::Bottom,
                    CursorStyle::ResizeUpDown,
                )
                .bottom_0()
                .left(px(CORNER))
                .right(px(CORNER))
                .h(px(EDGE)),
            )
        })
        .when(resize_enabled(ResizeEdge::Left, tiling), |root| {
            root.child(
                resize_zone(
                    "resize-left",
                    ResizeEdge::Left,
                    CursorStyle::ResizeLeftRight,
                )
                .left_0()
                .top(px(CORNER))
                .bottom(px(CORNER))
                .w(px(EDGE)),
            )
        })
        .when(resize_enabled(ResizeEdge::Right, tiling), |root| {
            root.child(
                resize_zone(
                    "resize-right",
                    ResizeEdge::Right,
                    CursorStyle::ResizeLeftRight,
                )
                .right_0()
                .top(px(CORNER))
                .bottom(px(CORNER))
                .w(px(EDGE)),
            )
        });

    let root = root
        .when(resize_enabled(ResizeEdge::TopLeft, tiling), |root| {
            root.child(
                resize_zone(
                    "resize-top-left",
                    ResizeEdge::TopLeft,
                    CursorStyle::ResizeUpLeftDownRight,
                )
                .top_0()
                .left_0()
                .size(px(CORNER)),
            )
        })
        .when(resize_enabled(ResizeEdge::TopRight, tiling), |root| {
            root.child(
                resize_zone(
                    "resize-top-right",
                    ResizeEdge::TopRight,
                    CursorStyle::ResizeUpRightDownLeft,
                )
                .top_0()
                .right_0()
                .size(px(CORNER)),
            )
        })
        .when(resize_enabled(ResizeEdge::BottomLeft, tiling), |root| {
            root.child(
                resize_zone(
                    "resize-bottom-left",
                    ResizeEdge::BottomLeft,
                    CursorStyle::ResizeUpRightDownLeft,
                )
                .bottom_0()
                .left_0()
                .size(px(CORNER)),
            )
        })
        .when(resize_enabled(ResizeEdge::BottomRight, tiling), |root| {
            root.child(
                resize_zone(
                    "resize-bottom-right",
                    ResizeEdge::BottomRight,
                    CursorStyle::ResizeUpLeftDownRight,
                )
                .bottom_0()
                .right_0()
                .size(px(CORNER)),
            )
        });
    root
}

/// Рисует кнопки, которые поддерживает оконная система для клиентской рамки.
pub(in crate::gpui_client) fn controls(
    palette: Palette,
    language: Language,
    supported: WindowControls,
    maximized: bool,
    visible: bool,
) -> Div {
    let mut row = div()
        .w(px(CONTROL_WIDTH))
        .h(px(CONTROL_SIZE))
        .flex_none()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(CONTROL_GAP));

    if supported.minimize {
        let label = language.tr("desktop.window.minimize");
        row = row.child(
            control_button(
                "window-minimize",
                label,
                palette,
                false,
                visible,
                |window, _| {
                    window.minimize_window();
                },
            )
            .child(minimize_glyph(palette)),
        );
    }
    if supported.maximize {
        let label = language.tr(if maximized {
            "desktop.window.restore"
        } else {
            "desktop.window.maximize"
        });
        row = row.child(
            control_button(
                "window-maximize",
                label,
                palette,
                false,
                visible,
                |window, _| {
                    window.zoom_window();
                },
            )
            .child(maximize_glyph(palette, maximized)),
        );
    }
    let close = language.tr("desktop.window.close");
    row.child(
        control_button("window-close", close, palette, true, visible, |_, app| {
            app.defer(super::WindowPlatform::request_quit);
        })
        .child(Icon::Close.element(px(14.), palette.icon)),
    )
}

/// Создаёт незаполненную область шапки, которую можно перетаскивать или открыть системное меню.
pub(in crate::gpui_client) fn drag_area() -> Div {
    div()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
        .on_mouse_down(MouseButton::Right, |event, window, _| {
            window.show_window_menu(event.position);
        })
}

/// Рисует доступную кнопку с подсказкой и вызывает переданное действие.
fn control_button(
    id: &'static str,
    label: &'static str,
    palette: Palette,
    danger: bool,
    visible: bool,
    action: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let button = div()
        .id(id)
        .size(px(CONTROL_SIZE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_color(palette.icon)
        .hover(move |style| {
            style
                .bg(if danger {
                    palette.danger
                } else {
                    palette.card_hover
                })
                .text_color(if danger {
                    rgb(0xffffff).into()
                } else {
                    palette.icon_hover
                })
        })
        .when(visible, |button| {
            button.tooltip(move |_, app| tooltip(palette, label.into(), app))
        });
    activate_click(button, None, palette, move |event, window, app| {
        if visible || matches!(event, gpui::ClickEvent::Keyboard(_)) {
            action(window, app);
        }
    })
}

/// Рисует квадрат развёртывания или два смещённых квадрата восстановления.
fn maximize_glyph(palette: Palette, maximized: bool) -> Div {
    let stroke = palette.icon;
    if maximized {
        div()
            .relative()
            .size(px(14.))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .size(px(10.))
                    .border_1()
                    .border_color(stroke)
                    .bg(palette.surface),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .size(px(10.))
                    .border_1()
                    .border_color(stroke)
                    .bg(palette.surface),
            )
    } else {
        div().size(px(13.)).border_1().border_color(stroke)
    }
}

/// Рисует короткую линию сворачивания в стиле оконных кнопок.
fn minimize_glyph(palette: Palette) -> Div {
    div().w(px(12.)).h(px(2.)).rounded(px(1.)).bg(palette.icon)
}

/// Создаёт узкую область края, чтобы системный композитор начал изменение размера по нажатию.
fn resize_zone(id: &'static str, edge: ResizeEdge, cursor: CursorStyle) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, _| {
            window.start_window_resize(edge)
        })
}

/// Убирает зоны, которые пересекают сторону, уже закреплённую композитором.
fn resize_enabled(edge: ResizeEdge, tiling: Tiling) -> bool {
    match edge {
        ResizeEdge::Top => !tiling.top,
        ResizeEdge::TopRight => !tiling.top && !tiling.right,
        ResizeEdge::Right => !tiling.right,
        ResizeEdge::BottomRight => !tiling.bottom && !tiling.right,
        ResizeEdge::Bottom => !tiling.bottom,
        ResizeEdge::BottomLeft => !tiling.bottom && !tiling.left,
        ResizeEdge::Left => !tiling.left,
        ResizeEdge::TopLeft => !tiling.top && !tiling.left,
    }
}

#[cfg(test)]
mod tests {
    use super::{ResizeEdge, Tiling, resize_enabled};

    /// Проверяет, что угловая зона не активна, если композитор уже закрепил любую её сторону.
    #[test]
    fn tiled_corner_has_no_resize_zone() {
        let tiling = Tiling {
            top: true,
            left: false,
            right: false,
            bottom: false,
        };
        assert!(!resize_enabled(ResizeEdge::TopLeft, tiling));
        assert!(!resize_enabled(ResizeEdge::Top, tiling));
        assert!(resize_enabled(ResizeEdge::BottomLeft, tiling));
    }
}
