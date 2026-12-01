//! Измеряет последнюю строку сообщения и выделяет место для времени и статуса.

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, HighlightStyle,
    InspectorElementId, IntoElement, LayoutId, Pixels, SharedString, Size, TextRun, TextStyle,
    WhiteSpace, Window, WrappedLine, px, size,
};
use std::ops::Range;

/// Размеры времени и статуса, которые рисует пузырь.
#[derive(Clone, Copy)]
pub(in crate::gpui_client) struct MessageMetadataSize {
    pub width: Pixels,  // Ширина всей группы в пунктах GPUI.
    pub height: Pixels, // Высота всей группы в пунктах GPUI.
}

impl MessageMetadataSize {
    /// Возвращает ширину последней строки вместе с отступом и метаданными.
    pub(in crate::gpui_client) fn trailing_width(self, last_line_width: Pixels) -> Pixels {
        last_line_width + px(8.) + self.width
    }

    /// Дополняет геометрию текста местом под метаданные.
    pub(in crate::gpui_client) fn reserve(
        self,
        text: Size<Pixels>,
        last_line: Option<&WrappedLine>,
        line_height: Pixels,
        wrap_width: Option<Pixels>,
    ) -> Size<Pixels> {
        let last_line_width = last_line
            .and_then(|line| line.position_for_index(line.len(), line_height))
            .map_or(px(0.), |end| end.x.ceil());
        let trailing_width = self.trailing_width(last_line_width);
        if wrap_width.is_none_or(|width| trailing_width <= width) {
            size(text.width.max(trailing_width), text.height.max(self.height))
        } else {
            size(
                text.width.max(self.width),
                text.height + line_height.max(self.height),
            )
        }
    }

    /// Оборачивает текстовый элемент, сохраняя его обработчики и исходные индексы.
    pub(in crate::gpui_client) fn wrap(
        self,
        content: impl IntoElement,
        text: SharedString,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    ) -> AnyElement {
        TextWithMetadataSpace {
            content: content.into_any_element(),
            text,
            highlights,
            metadata: self,
        }
        .into_any_element()
    }
}

/// Измеряет место под группу, а для отрисовки использует штатный текстовый элемент GPUI.
struct TextWithMetadataSpace {
    content: AnyElement, // Обычный или интерактивный текст.
    text: SharedString,  // Тот же отображаемый текст без служебных символов.
    highlights: Vec<(Range<usize>, HighlightStyle)>, // Стили, влияющие на ширину глифов.
    metadata: MessageMetadataSize, // Размеры группы в углу пузыря.
}

impl IntoElement for TextWithMetadataSpace {
    type Element = Self;

    /// Передаёт измеряемый элемент в дерево GPUI.
    fn into_element(self) -> Self {
        self
    }
}

impl Element for TextWithMetadataSpace {
    type RequestLayoutState = ();
    type PrepaintState = ();

    /// Сохраняет идентификаторы дочерних текстовых элементов.
    fn id(&self) -> Option<ElementId> {
        None
    }

    /// Оставляет отладочные метки внешнему пузырю и тексту.
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    /// Сначала переносит текст на полной ширине, затем выделяет место только у последнего ряда.
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (LayoutId, ()) {
        self.content.request_layout(window, app);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = style
            .line_height
            .to_pixels(font_size.into(), window.rem_size());
        let runs = text_runs(&style, self.text.len(), &self.highlights);
        let text = self.text.clone();
        let metadata = self.metadata;
        let layout = window.request_measured_layout(
            Default::default(),
            move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let wrap_width = width.filter(|_| style.white_space == WhiteSpace::Normal);
                let Ok(lines) = window.text_system().shape_text(
                    text.clone(),
                    font_size,
                    &runs,
                    wrap_width,
                    style.line_clamp,
                ) else {
                    return size(metadata.width, metadata.height);
                };
                let mut text_size = Size::<Pixels>::default();
                for line in &lines {
                    let line_size = line.size(line_height);
                    text_size.width = text_size.width.max(line_size.width.ceil());
                    text_size.height += line_size.height;
                }
                metadata.reserve(text_size, lines.last(), line_height, width)
            },
        );
        (layout, ())
    }

    /// Передаёт тексту всю ширину, включая свободное место перед временем.
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.content.prepaint_as_root(
            bounds.origin,
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::MinContent,
            ),
            window,
            app,
        );
    }

    /// Рисует штатный текст GPUI в рассчитанных границах.
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.content.paint(window, app);
    }
}

/// Применяет к замеру те же диапазоны стилей, что и StyledText.
fn text_runs(
    style: &TextStyle,
    length: usize,
    highlights: &[(Range<usize>, HighlightStyle)],
) -> Vec<TextRun> {
    let mut runs = Vec::new();
    let mut index = 0;
    for (range, highlight) in highlights {
        if index < range.start {
            runs.push(style.to_run(range.start - index));
        }
        runs.push(style.clone().highlight(*highlight).to_run(range.len()));
        index = range.end;
    }
    if index < length || runs.is_empty() {
        runs.push(style.to_run(length - index));
    }
    runs
}
