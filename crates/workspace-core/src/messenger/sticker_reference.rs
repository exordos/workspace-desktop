//! Собирает ссылки на стикеры и разбирает сообщения в формате Workspace.

use markdown::{ParseOptions, mdast::Node, to_mdast};
use uuid::Uuid;

const URI_PREFIX: &str = "urn:sticker:";
const MARKDOWN_PREFIX: &str = "![sticker](";

/// Собирает отдельное сообщение со стикером в формате Electron.
pub fn sticker_markdown(id: Uuid) -> String {
    format!("{MARKDOWN_PREFIX}{URI_PREFIX}{id})")
}

/// Читает UUID из ссылки Workspace, принимая только запись с дефисами.
pub fn sticker_id_from_source(source: &str) -> Option<Uuid> {
    let id = strip_prefix_ignore_case(source.trim(), URI_PREFIX)?;
    (id.len() == 36).then_some(())?;
    Uuid::try_parse(id).ok()
}

/// Возвращает стикер, если он занимает всё тело сообщения.
pub fn standalone_sticker_id(markdown: &str) -> Option<Uuid> {
    let source = strip_prefix_ignore_case(markdown.trim(), MARKDOWN_PREFIX)?.strip_suffix(')')?;
    sticker_id_from_source(source)
}

/// Проверяет, вставлено ли изображение стикера прямо в набираемое сообщение.
pub fn contains_sticker_image(markdown: &str) -> bool {
    if !markdown
        .as_bytes()
        .windows(URI_PREFIX.len())
        .any(|part| part.eq_ignore_ascii_case(URI_PREFIX.as_bytes()))
    {
        return false;
    }
    let Ok(document) = to_mdast(markdown, &ParseOptions::gfm()) else {
        return false;
    };
    let mut pending = vec![&document];
    while let Some(node) = pending.pop() {
        if let Node::Image(image) = node
            && strip_prefix_ignore_case(&image.url, URI_PREFIX).is_some()
        {
            return true;
        }
        pending.extend(node.children().into_iter().flatten());
    }
    false
}

/// Убирает служебный ASCII-префикс, сохраняя исходный текст после него.
fn strip_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let (start, rest) = value.split_at_checked(prefix.len())?;
    start.eq_ignore_ascii_case(prefix).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Совпадает с Electron и не принимает внешнюю ссылку или соседний текст.
    #[test]
    fn only_a_workspace_sticker_can_be_a_sticker_message() {
        let id = Uuid::from_u128(0xabc);
        let body = sticker_markdown(id);
        assert_eq!(standalone_sticker_id(&body), Some(id));
        assert_eq!(standalone_sticker_id(&body.to_ascii_uppercase()), Some(id));
        assert_eq!(standalone_sticker_id(&format!("до {body}")), None);
        assert_eq!(
            standalone_sticker_id("![sticker](https://example.test/a)"),
            None
        );
        assert_eq!(
            sticker_id_from_source(&format!("urn:sticker:{}", id.simple())),
            None
        );
        assert_eq!(
            sticker_id_from_source(&format!("urn:sticker:{id}?file=x")),
            None
        );
        assert!(contains_sticker_image(&format!("до {body} после")));
        assert!(!contains_sticker_image(&format!("`{body}`")));
    }
}
