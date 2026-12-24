//! Меняет разметку выделенного текста композера и сохраняет границы выделения UTF-16.

mod render;

pub use render::{StyledText, TextStyleSpan, render_inline_markdown};

/// Формат обычного сообщения, применимый локально перед отправкой Markdown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InlineTextStyle {
    Bold,          // Полужирный текст.
    Italic,        // Курсив.
    Strikethrough, // Зачёркивание.
    Code,          // Встроенный код.
}

/// Редакция текста и новое выделение в единицах UTF-16.
#[derive(Debug, Eq, PartialEq)]
pub struct FormattedSelection {
    pub text: String, // Готовый Markdown для композера.
    pub start: u32,   // Начало выделения или курсора.
    pub end: u32,     // Конец выделения.
}

/// Добавляет стиль или снимает тот же стиль вокруг выделения.
pub fn format_inline_selection(
    text: &str,
    start: u32,
    end: u32,
    style: InlineTextStyle,
) -> Option<FormattedSelection> {
    let start_byte = byte_index(text, start)?;
    let end_byte = byte_index(text, end)?;
    let selected = text.get(start_byte..end_byte)?;
    let mut left = &text[..start_byte];
    let mut right = &text[end_byte..];
    let mut marked = selected;
    if style == InlineTextStyle::Code && selected.contains(['\n', '\r']) {
        return None;
    }
    if style != InlineTextStyle::Code && !selected.is_empty() {
        marked = selected.trim();
        if marked.is_empty() {
            return Some(FormattedSelection {
                text: text.to_owned(),
                start,
                end,
            });
        }
        let leading = selected.len() - selected.trim_start().len();
        left = &text[..start_byte + leading];
        right = &text[start_byte + leading + marked.len()..];
    }
    let mark = delimiter(style, marked);
    let padding = if style == InlineTextStyle::Code
        && (marked.starts_with('`')
            || marked.ends_with('`')
            || marked.starts_with(' ') && marked.ends_with(' ') && !marked.trim().is_empty())
    {
        " "
    } else {
        ""
    };
    let open = format!("{mark}{padding}");
    let close = format!("{padding}{mark}");
    if let Some((before, after)) = left.strip_suffix(&open).zip(right.strip_prefix(&close))
        && before
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'\\')
            .count()
            .is_multiple_of(2)
    {
        return formatted(before, marked, after);
    }
    let prefix = format!("{left}{open}");
    let suffix = format!("{close}{right}");
    formatted(&prefix, marked, &suffix)
}

/// Находит границу символа, не разрешая Kotlin разделить UTF-16 суррогатную пару.
fn byte_index(text: &str, position: u32) -> Option<usize> {
    let mut offset = 0;
    for (index, character) in text.char_indices() {
        if offset == position {
            return Some(index);
        }
        offset += character.len_utf16() as u32;
        if offset > position {
            return None;
        }
    }
    (offset == position).then_some(text.len())
}

/// Выбирает маркер длиннее любой группы обратных кавычек внутри встроенного кода.
fn delimiter(style: InlineTextStyle, selected: &str) -> String {
    match style {
        InlineTextStyle::Bold => "**".into(),
        InlineTextStyle::Italic => "_".into(),
        InlineTextStyle::Strikethrough => "~~".into(),
        InlineTextStyle::Code => {
            let mut longest = 0;
            let mut run = 0;
            for byte in selected.bytes() {
                if byte == b'`' {
                    run += 1;
                    longest = longest.max(run);
                } else {
                    run = 0;
                }
            }
            "`".repeat(longest + 1)
        }
    }
}

/// Собирает строку и возвращает точные границы сохранённого выделения.
fn formatted(left: &str, selected: &str, right: &str) -> Option<FormattedSelection> {
    let start = u32::try_from(left.encode_utf16().count()).ok()?;
    let length = u32::try_from(selected.encode_utf16().count()).ok()?;
    Some(FormattedSelection {
        text: format!("{left}{selected}{right}"),
        start,
        end: start.checked_add(length)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сохраняет emoji и повторно снимает стиль без потери выделения.
    #[test]
    fn toggles_markers_without_splitting_utf16() {
        let changed = format_inline_selection("A😀 Б", 1, 3, InlineTextStyle::Bold).unwrap();
        assert_eq!(
            (changed.text.as_str(), changed.start, changed.end),
            ("A**😀** Б", 3, 5)
        );
        let restored = format_inline_selection(
            &changed.text,
            changed.start,
            changed.end,
            InlineTextStyle::Bold,
        )
        .unwrap();
        assert_eq!(
            (restored.text.as_str(), restored.start, restored.end),
            ("A😀 Б", 1, 3)
        );
        assert!(format_inline_selection("A😀", 1, 2, InlineTextStyle::Bold).is_none());
    }

    /// Встроенный код сохраняет кавычки внутри выделения и не захватывает соседний текст.
    #[test]
    fn code_escapes_adjacent_ticks_with_a_longer_span() {
        let changed = format_inline_selection("`x` next", 0, 3, InlineTextStyle::Code).unwrap();
        assert_eq!(changed.text, "`` `x` `` next");
        assert_eq!(
            format_inline_selection(
                &changed.text,
                changed.start,
                changed.end,
                InlineTextStyle::Code
            )
            .unwrap()
            .text,
            "`x` next"
        );
    }
}
