//! Находит подсказки и раскрывает шорткоды из словаря реакций в тексте сообщения.
//! Редактор получает диапазон вставки, а исходящая очередь получает подготовленный Markdown.

use std::{borrow::Cow, ops::Range, sync::LazyLock};

use markdown::{
    ParseOptions,
    mdast::{Node, ReferenceKind},
    to_mdast,
};

use super::quick_reactions::{catalog_names, shortcode_glyph};

/// Совпавшее имя из словаря, которое видит пользователь при выборе.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shortcode {
    pub name: &'static str,  // Точное имя или псевдоним без двоеточий.
    pub glyph: &'static str, // Полная Unicode-последовательность для вставки.
}

static NAMES: LazyLock<Vec<Shortcode>> = LazyLock::new(|| {
    let mut names: Vec<_> = catalog_names()
        .filter(|(name, _)| is_name(name))
        .map(|(name, glyph)| Shortcode { name, glyph })
        .collect();
    names.sort_unstable_by_key(|entry| entry.name);
    names
});

/// Возвращает первые совпадающие имена в алфавитном порядке, включая псевдонимы.
pub fn suggestions(prefix: &str, limit: usize) -> impl Iterator<Item = Shortcode> {
    let prefix = prefix.to_lowercase();
    let start = NAMES.partition_point(|entry| entry.name < prefix.as_str());
    NAMES[start..]
        .iter()
        .take_while(move |entry| entry.name.starts_with(&prefix))
        .take(limit)
        .copied()
}

/// Возвращает диапазон незавершённого шорткода и имя слева от курсора.
/// Если курсор внутри имени, при выборе заменится и остаток этого же шорткода.
pub fn query_at(text: &str, caret: usize) -> Option<(Range<usize>, &str)> {
    let before = text.get(..caret)?;
    let start = before.rfind(':')?;
    let prefix = &before[start + 1..];
    if !is_name(prefix) || !can_open(text, start) {
        return None;
    }
    let rest = &text[caret..];
    let suffix = rest
        .find(|character| !name_character(character))
        .unwrap_or(rest.len());
    let closed = rest.as_bytes().get(suffix) == Some(&b':');
    let end = caret + suffix + usize::from(closed);
    if closed && text[end..].chars().next().is_some_and(is_word_character) {
        return None;
    }
    Some((start..end, prefix))
}

/// Подставляет известные полные шорткоды только в обычном Markdown-тексте.
/// Код, HTML и адреса сохраняют исходные байты, черновик остаётся в редакторе.
pub fn expand_markdown(source: &str) -> Cow<'_, str> {
    if source.bytes().filter(|&byte| byte == b':').take(2).count() < 2 {
        return Cow::Borrowed(source);
    }
    let Ok(document) = to_mdast(source, &ParseOptions::gfm()) else {
        return Cow::Borrowed(source);
    };
    let mut pending = vec![&document];
    let mut result = String::new();
    let mut copied_until = 0;
    while let Some(node) = pending.pop() {
        match node {
            Node::Text(text) => {
                if let Some(position) = &text.position {
                    expand_text(
                        source,
                        position.start.offset..position.end.offset,
                        &mut result,
                        &mut copied_until,
                    );
                }
            }
            Node::Link(link)
                if link.position.as_ref().is_none_or(|position| {
                    source.as_bytes().get(position.start.offset) != Some(&b'[')
                }) =>
            {
                // У автоссылки подпись является самим адресом.
            }
            Node::LinkReference(link) if link.reference_kind != ReferenceKind::Full => {
                // В краткой записи текст ссылки служит её идентификатором.
            }
            Node::Image(_) | Node::ImageReference(_) => {}
            _ => pending.extend(node.children().into_iter().flatten().rev()),
        }
    }
    if copied_until == 0 {
        Cow::Borrowed(source)
    } else {
        result.push_str(&source[copied_until..]);
        Cow::Owned(result)
    }
}

/// Переносит изменённые фрагменты из одного текстового узла, оставляя разметку вокруг.
fn expand_text(source: &str, range: Range<usize>, result: &mut String, copied_until: &mut usize) {
    let Some(text) = source.get(range.clone()) else {
        return;
    };
    let mut next_opening = 0;
    for (open, _) in text.match_indices(':') {
        if open < next_opening {
            continue;
        }
        let tail = &text[open + 1..];
        let Some(end) = tail.find(|character| !name_character(character)) else {
            break;
        };
        let name = &tail[..end];
        if tail.as_bytes()[end] != b':' || !is_name(name) {
            continue;
        }
        next_opening = open + end + 2;
        let open = range.start + open;
        let close = range.start + next_opening;
        if can_open(source, open)
            && !source[close..]
                .chars()
                .next()
                .is_some_and(is_word_character)
            && let Some(glyph) =
                shortcode_glyph(name).or_else(|| shortcode_glyph(&name.to_lowercase()))
        {
            result.push_str(&source[*copied_until..open]);
            result.push_str(glyph);
            *copied_until = close;
        }
    }
}

/// Проверяет символы имён. Каталог включает диакритику и псевдонимы `+1` и `-1`.
fn is_name(name: &str) -> bool {
    name.starts_with(|character: char| {
        character.is_alphanumeric() || matches!(character, '+' | '-')
    }) && name.chars().all(name_character)
}

/// Разрешает буквы, цифры и разделители, которые встречаются в именах каталога.
fn name_character(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '_' | '+' | '-')
}

/// Учитывает границу слова. Двоеточие внутри URN или метки времени не открывает шорткод.
fn can_open(text: &str, offset: usize) -> bool {
    !text[..offset]
        .chars()
        .next_back()
        .is_some_and(is_word_character)
        && !is_escaped(text, offset)
}

/// Считает буквы, цифры и подчёркивание частью слова по обе стороны шорткода.
fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Проверяет, экранировано ли двоеточие нечётным числом обратных слешей.
fn is_escaped(text: &str, offset: usize) -> bool {
    text.as_bytes()[..offset]
        .iter()
        .rev()
        .take_while(|&&byte| byte == b'\\')
        .count()
        % 2
        != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Совпадение сохраняет набранный псевдоним и точный Unicode из каталога реакций.
    #[test]
    fn suggests_the_smile_alias_and_distinguishes_signed_aliases() {
        assert_eq!(
            suggestions("smi", 6).next(),
            Some(Shortcode {
                name: "smile",
                glyph: "😄"
            })
        );
        assert_eq!(suggestions("+", 1).next().unwrap().glyph, "👍");
        assert_eq!(suggestions("-", 1).next().unwrap().glyph, "👎");
    }

    /// Вставка заменяет только область шорткода, в том числе справа от курсора.
    #[test]
    fn replaces_the_whole_alias_at_the_caret() {
        let text = "Привет :smile:!";
        let start = "Привет ".len();
        assert_eq!(query_at(text, start + 4), Some((start..start + 7, "smi")));
        assert!(query_at(text, start + 7).is_none());
        assert!(query_at(r"\:smi", 5).is_none());
    }

    /// Раскрытие сохраняет неизвестные имена, код, экранирование и адреса ссылок.
    #[test]
    fn expands_only_complete_known_shortcodes_in_prose() {
        let input = "Привет :smile: **:heart:** :smi :unknown: `:smile:` \\:smile: [адрес](https://example.test/:smile:) https://example.test/:smile:\n\n```\n:smile:\n```\n\n    :smile:";
        assert_eq!(
            expand_markdown(input),
            "Привет 😄 **❤️** :smi :unknown: `:smile:` \\:smile: [адрес](https://example.test/:smile:) https://example.test/:smile:\n\n```\n:smile:\n```\n\n    :smile:"
        );
        assert_eq!(expand_markdown(":+1::-1: эффект :SMILE:"), "👍👎 эффект 😄");
        assert_eq!(
            expand_markdown("urn:time:2026-12-03T09:34:07Z x:smile: :smile:7 :smile:"),
            "urn:time:2026-12-03T09:34:07Z x:smile: :smile:7 😄"
        );
        assert_eq!(
            expand_markdown(
                "[:smile:](https://example.test/:smile:) <https://example.test/:smile:>"
            ),
            "[😄](https://example.test/:smile:) <https://example.test/:smile:>"
        );
        assert_eq!(
            expand_markdown("[смотри :smile:][x]\n\n[x]: https://example.test/:smile:"),
            "[смотри 😄][x]\n\n[x]: https://example.test/:smile:"
        );
        let short_references = "[:smile:] и [:smile:][]\n\n[:smile:]: https://example.test/";
        assert_eq!(expand_markdown(short_references), short_references);
    }
}
