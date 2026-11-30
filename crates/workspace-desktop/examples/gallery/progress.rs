//! Показывает проценты и вращающийся лоадер кнопки в обеих темах галереи.

use gpui::{Div, div, prelude::*};
use workspace_desktop::gpui_client::ui::{Button, ButtonProgress, Palette, TextRole, label};

/// Рисует фиксированные границы, середину и неопределённый ход.
pub(super) fn examples(palette: Palette, panel_id: &'static str) -> Div {
    let states = [
        (
            0usize,
            "0",
            ButtonProgress::Determinate {
                min: 0.0,
                max: 100.0,
                value: 0.0,
            },
        ),
        (
            1usize,
            "42",
            ButtonProgress::Determinate {
                min: 0.0,
                max: 100.0,
                value: 42.0,
            },
        ),
        (
            2usize,
            "100",
            ButtonProgress::Determinate {
                min: 0.0,
                max: 100.0,
                value: 100.0,
            },
        ),
        (3usize, "Неизвестно", ButtonProgress::Indeterminate),
    ];
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(label(palette, TextRole::Heading, "Прогресс кнопки"))
        .child(
            div()
                .flex()
                .items_start()
                .gap_3()
                .children(states.into_iter().map(|(index, name, progress)| {
                    let selector = format!("{panel_id}-progress-{name}-ring");
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new((panel_id, index), "")
                                .with_progress(progress, true)
                                .with_progress_selector(selector)
                                .render(palette, None, |_, _| {}),
                        )
                        .child(label(palette, TextRole::Caption, name))
                })),
        )
}
