//! Показывает состояние всего окна под шапкой приложения.

use super::{NotificationTone, Palette, TextRole, label};
use gpui::{Div, SharedString, div, prelude::*};

/// Рисует баннер, пока владелец передаёт текст состояния.
pub fn window_banner(
    palette: Palette,
    message: impl Into<SharedString>,
    tone: NotificationTone,
) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .px_3()
        .py_2()
        .bg(palette.card)
        .border_b_1()
        .border_color(match tone {
            NotificationTone::Info => palette.border,
            NotificationTone::Success => palette.presence_online,
            NotificationTone::Warning => palette.presence_away,
            NotificationTone::Error => palette.danger,
        })
        .child(label(palette, TextRole::Body, message.into()))
}
