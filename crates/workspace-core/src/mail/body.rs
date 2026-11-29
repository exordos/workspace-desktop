//! Превращает HTML письма в обычный текст для читателя.
//! Парсер разбирает локальную строку, а обход берёт текст и переносы без загрузки ресурсов.

use scraper::{Html, Node};

const PREVIEW_LIMIT: usize = 240;
const PREVIEW_HTML_BYTES: usize = 16 * 1024;

/// Оставляет начало текста с одним пробелом между словами для списка писем.
pub(super) fn preview(body: &str) -> String {
    let mut text: String = body
        .split_whitespace()
        .flat_map(|word| word.chars().chain(std::iter::once(' ')))
        .take(PREVIEW_LIMIT)
        .collect();
    text.truncate(text.trim_end().len());
    text
}

/// Приблизительно показывает начало HTML-письма, ограничивая работу на одну строку списка.
pub(super) fn html_preview(html: &str) -> String {
    let end = html.floor_char_boundary(html.len().min(PREVIEW_HTML_BYTES));
    preview(&html_as_text(&html[..end]))
}

/// Извлекает видимый текст из распространённых элементов почтовой разметки.
pub(super) fn html_as_text(html: &str) -> String {
    let document = Html::parse_document(html);
    let mut text = String::new();
    // Явный стек даёт пройти глубоко вложенное письмо без рекурсивных вызовов.
    let mut pending = vec![(document.tree.root(), false)];
    while let Some((node, leaving)) = pending.pop() {
        match node.value() {
            Node::Text(part) => append_text(&mut text, part),
            Node::Element(element) => {
                let name = element.name();
                if matches!(
                    name,
                    "head"
                        | "title"
                        | "script"
                        | "style"
                        | "template"
                        | "noscript"
                        | "svg"
                        | "iframe"
                        | "object"
                ) || element.attr("hidden").is_some()
                {
                    continue;
                }
                if matches!(
                    name,
                    "address"
                        | "blockquote"
                        | "br"
                        | "div"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "hr"
                        | "li"
                        | "p"
                        | "pre"
                        | "section"
                        | "tr"
                ) {
                    line_break(&mut text);
                } else if matches!(name, "td" | "th") {
                    append_text(&mut text, " ");
                }
            }
            _ => {}
        }
        if !leaving && let Some(last) = node.last_child() {
            pending.push((node, true));
            let mut child = Some(last);
            while let Some(next) = child {
                pending.push((next, false));
                child = next.prev_sibling();
            }
        }
    }
    text.trim().to_owned()
}

/// Склеивает соседний текст, сводя пробелы разметки к одному пробелу.
fn append_text(text: &mut String, part: &str) {
    for character in part.chars() {
        if matches!(character, ' ' | '\t' | '\r' | '\n' | '\x0C') {
            if !text.is_empty() && !text.ends_with([' ', '\n']) {
                text.push(' ');
            }
        } else {
            text.push(character);
        }
    }
}

/// Отделяет строки, если предыдущая строка содержала текст.
fn line_break(text: &mut String) {
    if text.ends_with(' ') {
        text.pop();
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
}
