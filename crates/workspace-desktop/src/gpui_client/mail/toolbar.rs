//! Собирает панели действий списка и открытого письма из общих кнопок GPUI.

use gpui::{App, Div, ElementId, FocusHandle, Stateful, Window, div, prelude::*, px};

use crate::gpui_client::ui::{Button, Icon, Palette, popup::tooltip};

/// Рисует квадратную кнопку с названием действия в подсказке.
pub(super) fn action_button(
    id: impl Into<ElementId>,
    palette: Palette,
    icon: Icon,
    title: &str,
    focus: Option<&FocusHandle>,
    on_activate: Option<impl Fn(&mut Window, &mut App) + 'static>,
) -> Stateful<Div> {
    let mut button = Button::new(id, "");
    button.disabled = on_activate.is_none();
    let icon_color = match (button.disabled, icon) {
        (true, _) => palette.disabled,
        (false, Icon::Delete | Icon::MailDelete) => palette.danger,
        _ => palette.text,
    };
    let title = title.to_owned();
    button
        .render(palette, focus, move |window, app| {
            if let Some(activate) = &on_activate {
                activate(window, app);
            }
        })
        .size(px(40.))
        .flex_none()
        .p_0()
        .child(icon.element(px(28.), icon_color))
        .tooltip(move |_, app| tooltip(palette, title.clone().into(), app))
}

/// Отличает конверт для отметки «Непрочитанное» красной точкой.
pub(super) fn with_unread_dot(
    button: Stateful<Div>,
    palette: Palette,
    enabled: bool,
) -> Stateful<Div> {
    button.relative().child(
        div()
            .absolute()
            .top(px(9.))
            .right(px(8.))
            .size(px(6.))
            .rounded_full()
            .bg(if enabled {
                palette.unread
            } else {
                palette.disabled
            }),
    )
}

/// Даёт соседним кнопкам общий отступ и позволяет перенести их в узкой области.
pub(super) fn action_group() -> Div {
    div()
        .flex()
        .flex_wrap()
        .min_w_0()
        .items_center()
        .gap(px(8.))
}

/// Прижимает группы к краям и переносит правую группу, если они не помещаются вместе.
pub(super) fn action_bar(left: Div, right: Div) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex_none()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(8.))
        .child(left)
        .child(right.flex_grow().justify_end())
}
