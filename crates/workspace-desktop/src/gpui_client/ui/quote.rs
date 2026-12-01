//! Рисует общую рамку цитаты для истории и короткий предпросмотр для композера.

use gpui::{Div, FontWeight, SharedString, div, prelude::*, px};

use super::{
    Palette, TextRole, ellipsized_label, label,
    theme::{CONTROL_RADIUS, PANEL_RADIUS},
};

/// Выбирает фон рамки там, где экран показывает цитату.
#[derive(Clone, Copy)]
pub enum QuoteSurface {
    Message,       // Нейтральная подложка цитаты в сообщении.
    TintedMessage, // Акцентная подложка для разделения уровней вложенности.
    Composer,      // Та же поверхность, что и у композера под предпросмотром.
}

/// Рисует автора и тело цитаты. Тело может содержать текст и другие рамки.
pub fn quote_frame(
    palette: Palette,
    surface: QuoteSurface,
    heading: impl Into<SharedString>,
    body: impl IntoElement,
) -> Div {
    let heading = quote_frame_heading(palette, surface, heading);
    quote_frame_with_header(palette, surface, heading, body)
}

/// Рисует одну строку автора цитаты в истории или над полем ввода.
pub(in crate::gpui_client) fn quote_frame_heading(
    palette: Palette,
    surface: QuoteSurface,
    heading: impl Into<SharedString>,
) -> Div {
    let heading = heading.into().replace(['\r', '\n'], " ");
    // Контрастный оттенок сохраняет читаемость на разных подложках.
    let title_palette = Palette {
        text: palette.focus,
        ..palette
    };
    let title = match surface {
        QuoteSurface::Composer => ellipsized_label(title_palette, TextRole::Label, heading),
        QuoteSurface::Message | QuoteSurface::TintedMessage => {
            label(title_palette, TextRole::Caption, heading)
                .text_color(title_palette.text)
                .font_weight(FontWeight::MEDIUM)
                .line_height(px(16.))
                .truncate()
        }
    };
    title.debug_selector(|| "quote-frame-heading".into())
}

/// Оформляет рамку для цитаты с готовой строкой заголовка.
pub(in crate::gpui_client) fn quote_frame_with_header(
    palette: Palette,
    surface: QuoteSurface,
    heading: impl IntoElement,
    body: impl IntoElement,
) -> Div {
    let (fill, radius, vertical_padding, gap) = match surface {
        QuoteSurface::Message => (palette.field, PANEL_RADIUS, px(6.), px(2.)),
        QuoteSurface::TintedMessage => (palette.accent_soft, PANEL_RADIUS, px(6.), px(2.)),
        QuoteSurface::Composer => (palette.surface, CONTROL_RADIUS, px(8.), px(4.)),
    };
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .max_w_full()
        .gap(gap)
        .px(px(8.))
        .py(vertical_padding)
        .rounded(radius)
        .border_l_2()
        .border_color(palette.accent)
        .bg(fill)
        .child(heading)
        .child(body)
}

/// Показывает готовый текст ответа над полем. Состав и источник фрагмента задаёт экран.
pub fn quote_preview(
    palette: Palette,
    heading: impl Into<SharedString>,
    snippet: impl Into<SharedString>,
) -> Div {
    let snippet = snippet.into();
    let body = div().min_w_0().when(!snippet.is_empty(), |body| {
        // Ограничение высоты учитывает и переносы, и явные переводы строки в тексте.
        body.child(
            label(palette, TextRole::Body, snippet)
                .line_clamp(2)
                .max_h(px(40.)),
        )
    });
    quote_frame(palette, QuoteSurface::Composer, heading, body)
}
