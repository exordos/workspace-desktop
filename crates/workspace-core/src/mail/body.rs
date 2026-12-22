//! Превращает HTML письма в обычный текст для читателя.
//! Парсер разбирает локальную строку, а обход берёт текст и переносы без загрузки ресурсов.

use super::MailImageRef;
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

/// Готовит ограниченную разметку письма без ресурсов и исполняемого содержимого.
/// При слишком большом письме вызывающая сторона показывает обычный текст.
#[cfg(test)]
pub(super) fn safe_mail_html(html: &str) -> Option<String> {
    safe_mail_document(html, &serde_json::Value::Null, &[]).map(|(document, _)| document)
}

/// Готовит документ и список источников для локальной подстановки.
pub(super) fn safe_mail_document(
    html: &str,
    inline_images: &serde_json::Value,
    attachments: &[String],
) -> Option<(String, Vec<MailImageRef>)> {
    if html.len() > 256 * 1024 {
        return None;
    }
    let document = Html::parse_document(html);
    let mut output = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style>body{font: -apple-system-body;overflow-wrap:anywhere;margin:0}table{max-width:100%;border-collapse:collapse}td,th{padding:3px}pre{white-space:pre-wrap}</style></head><body>",
    );
    let mut pending = vec![(document.tree.root(), false)];
    let mut visited = 0usize;
    let mut images = Vec::new();
    while let Some((node, leaving)) = pending.pop() {
        visited += 1;
        if visited > 50_000 || output.len() > 512 * 1024 {
            return None;
        }
        match node.value() {
            Node::Text(text) => escape_html(&mut output, text),
            Node::Element(element) => {
                let name = element.name();
                if matches!(
                    name,
                    "head"
                        | "script"
                        | "style"
                        | "template"
                        | "noscript"
                        | "svg"
                        | "math"
                        | "iframe"
                        | "object"
                        | "form"
                ) || element.attr("hidden").is_some()
                {
                    continue;
                }
                if name == "img" {
                    let source = element
                        .attr("src")
                        .and_then(|src| image_source(src, inline_images, attachments));
                    if let Some(source) = source
                        && images.len() < 100
                    {
                        let index = images.len();
                        images.push(source);
                        output.push_str(&format!("<img src=\"workspace-image:{index}\" alt=\""));
                        escape_html(&mut output, element.attr("alt").unwrap_or(""));
                        output.push_str("\">");
                    } else {
                        escape_html(&mut output, element.attr("alt").unwrap_or(""));
                    }
                    continue;
                }
                let allowed = matches!(
                    name,
                    "a" | "address"
                        | "b"
                        | "blockquote"
                        | "br"
                        | "code"
                        | "div"
                        | "em"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "hr"
                        | "i"
                        | "li"
                        | "ol"
                        | "p"
                        | "pre"
                        | "s"
                        | "small"
                        | "span"
                        | "strong"
                        | "sub"
                        | "sup"
                        | "table"
                        | "tbody"
                        | "td"
                        | "th"
                        | "thead"
                        | "tr"
                        | "u"
                        | "ul"
                );
                if allowed {
                    if leaving {
                        output.push_str("</");
                        output.push_str(name);
                        output.push('>');
                        continue;
                    }
                    output.push('<');
                    output.push_str(name);
                    if name == "a"
                        && let Some(href) = element.attr("href")
                        && let Ok(url) = reqwest::Url::parse(href)
                        && matches!(url.scheme(), "https" | "http")
                        && url.host_str().is_some()
                        && url.username().is_empty()
                        && url.password().is_none()
                    {
                        output.push_str(" href=\"");
                        escape_html(&mut output, url.as_str());
                        output.push('"');
                    }
                    output.push('>');
                    if matches!(name, "br" | "hr") {
                        continue;
                    }
                    pending.push((node, true));
                }
                pending.extend(node.children().rev().map(|child| (child, false)));
            }
            _ => pending.extend(node.children().rev().map(|child| (child, false))),
        }
    }
    output.push_str("</body></html>");
    Some((output, images))
}

/// Проверяет CID по вложениям письма или выделяет HTTPS-адрес.
fn image_source(
    src: &str,
    inline_images: &serde_json::Value,
    attachments: &[String],
) -> Option<MailImageRef> {
    if src.len() > 4096 {
        return None;
    }
    if src
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("cid:"))
    {
        let decoded = decode_cid(&src[4..])?;
        let cid = decoded.trim().trim_start_matches('<').trim_end_matches('>');
        let urn = inline_images.as_object()?.get(cid)?.as_str()?;
        let id = urn.strip_prefix("urn:file:")?;
        if uuid::Uuid::parse_str(id).ok()?.is_nil() || !attachments.iter().any(|item| item == urn) {
            return None;
        }
        return Some(MailImageRef::Inline(urn.to_owned()));
    }
    let url = reqwest::Url::parse(src).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(MailImageRef::Remote(url.to_string()))
}

/// Декодирует процентные байты CID.
fn decode_cid(value: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut input = value.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let high = char::from(input.next()?).to_digit(16)?;
            let low = char::from(input.next()?).to_digit(16)?;
            bytes.push((high * 16 + low) as u8);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// Экранирует текст и значения атрибутов при создании документа.
fn escape_html(output: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#39;"),
            _ => output.push(character),
        }
    }
}

#[cfg(test)]
mod safe_html_tests {
    use super::safe_mail_html;

    /// Проверяет удаление активного содержимого и всех внешних ресурсов.
    #[test]
    fn strips_network_and_executable_content() {
        let html = safe_mail_html(r#"<p onclick="evil()">Hello &amp; world</p>
          <script>evil()</script><style>@import 'https://tracker.invalid';</style>
          <img src="https://tracker.invalid/pixel" srcset="https://tracker.invalid/2 2x" alt="Photo">
          <svg><image href="https://tracker.invalid/svg"/></svg>
          <a href="javascript:evil()">Bad</a><a href="https://example.org/">Good</a>"#).unwrap();
        assert!(!html.contains("tracker.invalid"));
        assert!(!html.contains("onclick"));
        assert!(!html.contains("javascript:"));
        assert!(!html.contains("evil()"));
        assert!(html.contains("https://example.org/"));
        assert!(html.contains("Hello &amp; world"));
        assert!(html.contains("default-src 'none'"));
    }

    /// Проверяет привязку CID к вложению и отделение внешних адресов.
    #[test]
    fn resolves_only_attached_cids() {
        let urn = "urn:file:12345678-1234-1234-1234-123456789abc";
        let mapping = serde_json::json!({"logo@example.test": urn, "bad": "urn:file:invalid"});
        let (html, images) = super::safe_mail_document(
            r#"<img src="cid:logo%40example.test"><img src="cid:bad"><img src="https://example.test/image">"#,
            &mapping,
            &[urn.to_owned()],
        ).unwrap();
        assert_eq!(
            images,
            vec![
                super::MailImageRef::Inline(urn.to_owned()),
                super::MailImageRef::Remote("https://example.test/image".to_owned()),
            ]
        );
        assert!(html.contains("workspace-image:0"));
        assert!(html.contains("workspace-image:1"));
        assert!(!html.contains("example.test/image"));
        assert!(
            super::safe_mail_document(r#"<img src="cid:logo%40example.test">"#, &mapping, &[])
                .unwrap()
                .1
                .is_empty()
        );
    }

    /// Проверяет переход к тексту для слишком большого HTML.
    #[test]
    fn limits_document_size() {
        assert!(safe_mail_html(&"x".repeat(256 * 1024 + 1)).is_none());
    }
}
