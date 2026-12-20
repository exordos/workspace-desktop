//! Рисует общую рамку цитаты для истории и короткий предпросмотр для композера.

use gpui::{AnyElement, Div, FontWeight, SharedString, div, prelude::*, px};

use super::{
    Palette, TextRole, ellipsized_label, ellipsized_text, label, text_role,
    theme::{CONTROL_RADIUS, PANEL_RADIUS, first_line_label},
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
        QuoteSurface::Message | QuoteSurface::TintedMessage => ellipsized_text(
            text_role(title_palette, TextRole::Caption)
                .text_color(title_palette.text)
                .font_weight(FontWeight::MEDIUM)
                .line_height(px(16.)),
            heading,
            px(16.),
            None,
            None,
        ),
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
    quote_frame_surface(palette, surface)
        .child(heading)
        .child(body)
}

/// Задаёт поля, цвет и акцентную границу карточки цитаты.
fn quote_frame_surface(palette: Palette, surface: QuoteSurface) -> Div {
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
}

/// Показывает текст цитаты в одну строку или с переносами по выбору пользователя.
pub(in crate::gpui_client) fn quote_body_text(
    palette: Palette,
    snippet: SharedString,
    full: bool,
) -> Option<Div> {
    (!snippet.is_empty()).then(|| {
        if full {
            label(palette, TextRole::Body, snippet).min_w_0()
        } else {
            first_line_label(palette, TextRole::Body, &snippet)
        }
        .debug_selector(|| "quote-body-text".into())
    })
}

/// Размещает квадратную миниатюру слева от автора и тела цитаты.
pub(in crate::gpui_client) fn reply_quote_frame(
    palette: Palette,
    surface: QuoteSurface,
    heading: impl Into<SharedString>,
    body: Div,
    thumbnail: Option<AnyElement>,
) -> Div {
    let heading = quote_frame_heading(palette, surface, heading);
    if let Some(thumbnail) = thumbnail {
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(heading)
            .child(body);
        let content = div()
            .flex()
            .items_start()
            .min_w_0()
            .child(thumbnail)
            .child(text);
        quote_frame_surface(palette, surface).child(content)
    } else {
        quote_frame_with_header(palette, surface, heading, body)
    }
}

/// Показывает готовый текст ответа над полем. Состав и источник фрагмента задаёт экран.
pub fn quote_preview(
    palette: Palette,
    heading: impl Into<SharedString>,
    snippet: impl Into<SharedString>,
    full: bool,
    thumbnail: Option<AnyElement>,
) -> Div {
    let body = div()
        .min_w_0()
        .children(quote_body_text(palette, snippet.into(), full));
    reply_quote_frame(palette, QuoteSurface::Composer, heading, body, thumbnail)
}
