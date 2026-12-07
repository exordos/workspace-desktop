//! Общая карточка вложения: имя, состояние и действие принадлежат вызывающему экрану.

use crate::gpui_client::{
    Language,
    ui::{Button, Icon, Palette, TextRole, ellipsized_label},
};
use gpui::{App, Div, ElementId, FocusHandle, Stateful, Window, div, prelude::*, px};

/// Показывает точный размер в байтах или округлённый размер в более крупной единице.
pub(super) fn attachment_size(bytes: u64, language: Language) -> String {
    let (number, unit) = if bytes >= 1024 * 1024 {
        (
            format!("{:.1}", bytes as f64 / (1024.0 * 1024.0)),
            "mail.attachments.mib",
        )
    } else if bytes >= 1024 {
        (
            format!("{:.1}", bytes as f64 / 1024.0),
            "mail.attachments.kib",
        )
    } else {
        (bytes.to_string(), "mail.attachments.bytes")
    };
    format!("{number} {}", language.tr(unit))
}

/// Показывает файл и одно доступное действие без собственного состояния.
pub(in crate::gpui_client) fn attachment_card(
    id: impl Into<ElementId>,
    name: String,
    detail: String,
    action_label: &'static str,
    disabled: bool,
    palette: Palette,
    on_activate: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    attachment_card_focused(
        id,
        name,
        detail,
        action_label,
        (disabled, None),
        palette,
        on_activate,
    )
}

/// Рисует карточку с постоянной точкой клавиатурного фокуса.
pub(in crate::gpui_client) fn attachment_card_focused(
    id: impl Into<ElementId>,
    name: String,
    detail: String,
    action_label: &'static str,
    availability: (bool, Option<&FocusHandle>),
    palette: Palette,
    on_activate: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut action = Button::new(id, "");
    action.disabled = availability.0;
    let detail_palette = Palette {
        text: palette.text_secondary,
        ..palette
    };
    action
        .render(palette, availability.1, on_activate)
        .w(px(240.))
        .h(px(56.))
        .justify_start()
        .gap(px(12.))
        .px(px(8.))
        .child(
            div()
                .size(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(palette.background)
                .child(Icon::MailFile.element(px(18.), palette.icon)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(ellipsized_label(
                    palette,
                    TextRole::Label,
                    name.replace(['\r', '\n'], " "),
                ))
                .child(
                    ellipsized_label(detail_palette, TextRole::Label, detail),
                )
                .debug_selector(|| "mail-attachment-labels".into()),
        )
        .when(availability.1.is_none(), |card| {
            card.child(Icon::Close.element(px(28.), palette.icon).flex_none())
        })
        .tooltip(move |_, app| {
            crate::gpui_client::ui::popup::tooltip(palette, action_label.into(), app)
        })
}
