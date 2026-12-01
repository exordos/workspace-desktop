//! Показывает рамки цитат в сообщениях и оба режима предпросмотра в композере.

use gpui::{Div, div, prelude::*, px};
use workspace_desktop::gpui_client::ui::{
    Palette, QuoteSurface, TextRole, label, quote_frame, quote_preview,
};

/// Собирает короткую цитату, соседние цитаты и два уровня вложенности.
pub(super) fn messages(palette: Palette) -> Div {
    let source = quote_frame(
        palette,
        QuoteSurface::Message,
        "Павел",
        label(palette, TextRole::Body, "Обновил сценарий встречи."),
    );
    let nested = quote_frame(
        palette,
        QuoteSurface::TintedMessage,
        "Мария",
        div().flex().flex_col().gap_1().child(source).child(label(
            palette,
            TextRole::Body,
            "Проверю его до встречи.",
        )),
    );

    div()
        .flex()
        .flex_col()
        .gap_2()
        .min_w_0()
        .child(
            div()
                .max_w(px(320.))
                .flex()
                .flex_col()
                .gap_2()
                .p(px(12.))
                .rounded(px(8.))
                .bg(palette.message)
                .child(quote_frame(
                    palette,
                    QuoteSurface::Message,
                    "Мария",
                    label(palette, TextRole::Body, "Проверю его до встречи."),
                ))
                .child(label(palette, TextRole::Body, "Спасибо!")),
        )
        .child(
            div().flex().justify_end().child(
                div()
                    .max_w(px(320.))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(palette.message_own)
                    .child(nested)
                    .child(quote_frame(
                        palette,
                        QuoteSurface::Message,
                        "Елена",
                        label(palette, TextRole::Body, "Согласовала время."),
                    ))
                    .child(label(palette, TextRole::Body, "Вижу оба сообщения.")),
            ),
        )
}

/// Показывает один и тот же многострочный текст в двух режимах над редактором.
pub(super) fn composer_preview(palette: Palette, panel_id: &'static str) -> Div {
    let author = "Ответить: Мария Петрова";
    let text = "Подготовила подробный план встречи, добавила к нему примеры для обсуждения и собрала вопросы, по которым нужно принять решение.\nПроверьте второй пример перед встречей, пожалуйста.";
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_1()
        .child(label(palette, TextRole::Caption, "Компактный режим"))
        .child(
            quote_preview(palette, author, text, false, None)
                .debug_selector(move || format!("{panel_id}-reply-preview")),
        )
        .child(label(palette, TextRole::Caption, "Полный текст"))
        .child(
            quote_preview(palette, author, text, true, None)
                .debug_selector(move || format!("{panel_id}-reply-full-preview")),
        )
}
