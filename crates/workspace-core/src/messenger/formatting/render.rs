//! Переводит видимый Markdown сообщения в текст и диапазоны начертания UTF-16.

use std::collections::HashSet;

use markdown::{ParseOptions, mdast::Node, to_mdast};

use super::InlineTextStyle;
use crate::{messenger::encryption::fragments::is_fragment_link, sync::MAX_MESSAGE_CHARACTERS};

/// Диапазон начертания в уже подготовленном тексте истории.
#[derive(Debug, Eq, PartialEq)]
pub struct TextStyleSpan {
    pub start: u32,             // Включённый индекс UTF-16.
    pub end: u32,               // Исключённый индекс UTF-16.
    pub style: InlineTextStyle, // Начертание, которое может сочетаться с другими.
}

/// Видимая часть сообщения без тегов, URL и скрытых данных Workspace.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct StyledText {
    pub text: String,              // Текст, готовый для нативного отображения.
    pub spans: Vec<TextStyleSpan>, // Начертания могут перекрываться.
}

/// Применяет общий Markdown AST к уже разрешённому для показа обычному тексту.
/// Пустой результат оставляет HTML и неподдерживаемые тела скрытыми без исходного fallback.
pub fn render_inline_markdown(source: &str) -> StyledText {
    if source.len() > MAX_MESSAGE_CHARACTERS * 4 || source.chars().count() > MAX_MESSAGE_CHARACTERS
    {
        return StyledText::default();
    }
    let Ok(node) = to_mdast(source, &ParseOptions::gfm()) else {
        return StyledText::default();
    };
    let mut result = Renderer {
        hidden_definitions: hidden_definitions(&node),
        ..Renderer::default()
    };
    if result.append(&node, 0) {
        result.output
    } else {
        StyledText::default()
    }
}

/// Собирает Unicode-текст и отслеживает индекс без повторного обхода уже готовых строк.
#[derive(Default)]
struct Renderer {
    output: StyledText,                  // Текст и готовые диапазоны.
    hidden_definitions: HashSet<String>, // Подписи ссылок с закрытыми целями.
    position: u32,                       // Конец текста в единицах UTF-16.
}

impl Renderer {
    /// Добавляет безопасный узел. Отказ защищает вложенный текст из raw HTML в соседних узлах.
    fn append(&mut self, node: &Node, depth: u8) -> bool {
        if depth >= 64 {
            return false;
        }
        let start = self.position;
        let style = match node {
            Node::Strong(_) => Some(InlineTextStyle::Bold),
            Node::Emphasis(_) => Some(InlineTextStyle::Italic),
            Node::Delete(_) => Some(InlineTextStyle::Strikethrough),
            Node::InlineCode(_) | Node::Code(_) => Some(InlineTextStyle::Code),
            _ => None,
        };
        match node {
            Node::Html(_) => return false,
            Node::Text(text) => self.push(&text.value),
            Node::InlineCode(code) => self.push(&code.value),
            Node::Code(code) => self.push(&code.value),
            Node::Break(_) => self.push("\n"),
            Node::Link(link) if hidden_link(&link.url) => {}
            Node::LinkReference(link) if self.hidden_definitions.contains(&link.identifier) => {}
            Node::Image(image) if !hidden_link(&image.url) => self.push(&image.alt),
            Node::ImageReference(image) if !self.hidden_definitions.contains(&image.identifier) => {
                self.push(&image.alt);
            }
            Node::Definition(_) | Node::FootnoteDefinition(_) | Node::FootnoteReference(_) => {}
            _ => {
                let separator = match node {
                    Node::Root(_) | Node::Blockquote(_) | Node::ListItem(_) => "\n\n",
                    Node::List(_) | Node::Table(_) => "\n",
                    Node::TableRow(_) => " ",
                    _ => "",
                };
                if let Some(children) = node.children()
                    && !self.append_children(children, separator, depth + 1)
                {
                    return false;
                }
            }
        }
        if let Some(style) = style
            && start < self.position
        {
            self.output.spans.push(TextStyleSpan {
                start,
                end: self.position,
                style,
            });
        }
        true
    }

    /// Сохраняет границы видимых блоков без пустых строк на месте скрытых элементов.
    fn append_children(&mut self, nodes: &[Node], separator: &str, depth: u8) -> bool {
        let beginning = self.position;
        for node in nodes {
            let before_separator = (self.output.text.len(), self.position);
            if self.position != beginning {
                self.push(separator);
            }
            let before_node = self.position;
            if !self.append(node, depth) {
                return false;
            }
            if self.position == before_node {
                self.output.text.truncate(before_separator.0);
                self.position = before_separator.1;
            }
        }
        true
    }

    /// Добавляет текст и сдвигает позицию на число кодовых единиц UTF-16.
    fn push(&mut self, text: &str) {
        self.output.text.push_str(text);
        self.position += text.encode_utf16().count() as u32;
    }
}

/// Скрывает ссылки на структурные карточки, которые подтверждает их собственный маршрут.
fn hidden_link(url: &str) -> bool {
    const CARD_PREFIXES: [&[u8]; 2] = [b"urn:quote:", b"urn:forward:"];
    is_fragment_link(url)
        || CARD_PREFIXES.iter().any(|prefix| {
            url.as_bytes()
                .get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })
}

/// Убирает подписи ссылок и изображений, которые ссылаются на закрытое определение.
fn hidden_definitions(document: &Node) -> HashSet<String> {
    let mut result = HashSet::new();
    let mut nodes = vec![document];
    while let Some(node) = nodes.pop() {
        if let Node::Definition(definition) = node
            && hidden_link(&definition.url)
        {
            result.insert(definition.identifier.clone());
        }
        nodes.extend(node.children().into_iter().flatten());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет сочетание стилей, эмодзи, комбинируемую букву, код и экранированный Markdown.
    #[test]
    fn styles_use_utf16_and_keep_literal_delimiters() {
        let styled = render_inline_markdown("😀 **ж *е\u{301}*** \\*literal\\* ~~x~~ `a*b`");
        assert_eq!(styled.text, "😀 ж е\u{301} *literal* x a*b");
        let text: Vec<_> = styled.text.encode_utf16().collect();
        let spans: Vec<_> = styled
            .spans
            .iter()
            .map(|span| {
                (
                    span.style,
                    String::from_utf16(&text[span.start as usize..span.end as usize]).unwrap(),
                )
            })
            .collect();
        assert_eq!(
            spans,
            [
                (InlineTextStyle::Italic, "е\u{301}".into()),
                (InlineTextStyle::Bold, "ж е\u{301}".into()),
                (InlineTextStyle::Strikethrough, "x".into()),
                (InlineTextStyle::Code, "a*b".into()),
            ]
        );
    }

    /// Оставляет разрешённую подпись и текст цитаты, не проецируя их цели или служебные цитаты.
    #[test]
    fn links_mentions_and_quotes_return_only_visible_text() {
        let styled = render_inline_markdown(
            "[**Анна**](urn:user:00000000-0000-0000-0000-000000000001 \"silent\") [Ссылка](https://example.test/secret)\n\n> ~~Цитата~~\n\n[скрыто](URN:QUOTE:private) [исполнить](javascript:alert()) ![описание](https://example.test/image)",
        );
        assert_eq!(styled.text, "Анна Ссылка\n\nЦитата\n\n исполнить описание");
        assert_eq!(styled.spans.len(), 2);
    }

    /// Не показывает содержимое HTML, даже если Markdown поместил его между разными узлами.
    #[test]
    fn html_and_hidden_fragments_are_not_exposed() {
        assert_eq!(
            render_inline_markdown("Hello <span hidden>secret</span>").text,
            ""
        );
        assert_eq!(
            render_inline_markdown("<div hidden>\n\n**secret**\n\n</div>").text,
            ""
        );
        assert_eq!(
            render_inline_markdown("[private](urn:secret:sealed)[also private][ref]![alt][ref]\n\n[ref]: urn:secret:sealed").text,
            ""
        );
        assert_eq!(
            render_inline_markdown("`<b>literal</b>`").text,
            "<b>literal</b>"
        );
    }

    /// Проверяет одинаковый результат выбранного стиля в редакторе и в истории.
    #[test]
    fn renders_the_editor_output() {
        for style in [
            InlineTextStyle::Bold,
            InlineTextStyle::Italic,
            InlineTextStyle::Strikethrough,
            InlineTextStyle::Code,
        ] {
            let formatted =
                super::super::format_inline_selection("До 😀 после", 3, 5, style).unwrap();
            let rendered = render_inline_markdown(&formatted.text);
            assert_eq!(rendered.text, "До 😀 после");
            assert_eq!(
                rendered.spans,
                [TextStyleSpan {
                    start: 3,
                    end: 5,
                    style
                }]
            );
        }
    }
}
