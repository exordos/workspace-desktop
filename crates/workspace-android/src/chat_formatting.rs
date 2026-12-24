//! Передаёт Android локальные операции форматирования Markdown с выделением UTF-16.

use crate::sections::SectionWriteError;
use workspace_core::messenger::formatting::{
    InlineTextStyle, format_inline_selection, render_inline_markdown,
};

/// Кнопки поддерживаемой разметки в редакторе Android.
#[derive(uniffi::Enum)]
pub enum ChatTextStyle {
    Bold,          // Полужирный.
    Italic,        // Курсив.
    Strikethrough, // Зачёркивание.
    Code,          // Встроенный код.
}

/// Текст и новое выделение для Jetpack Compose.
#[derive(uniffi::Record)]
pub struct ChatFormattedSelection {
    pub text: String,         // Готовая редакция текста.
    pub selection_start: u32, // Первый индекс UTF-16.
    pub selection_end: u32,   // Последний индекс UTF-16.
}

/// Переключает выбранный стиль без записи черновика или обращения к серверу.
#[uniffi::export]
pub fn format_chat_selection(
    text: String,
    selection_start: u32,
    selection_end: u32,
    style: ChatTextStyle,
) -> Result<ChatFormattedSelection, SectionWriteError> {
    let style = match style {
        ChatTextStyle::Bold => InlineTextStyle::Bold,
        ChatTextStyle::Italic => InlineTextStyle::Italic,
        ChatTextStyle::Strikethrough => InlineTextStyle::Strikethrough,
        ChatTextStyle::Code => InlineTextStyle::Code,
    };
    let range = selection_start.min(selection_end)..selection_start.max(selection_end);
    let result = format_inline_selection(&text, range.start, range.end, style)
        .ok_or(SectionWriteError::InvalidInput)?;
    let (selection_start, selection_end) = if selection_start <= selection_end {
        (result.start, result.end)
    } else {
        (result.end, result.start)
    };
    Ok(ChatFormattedSelection {
        text: result.text,
        selection_start,
        selection_end,
    })
}

/// Начертание видимого текста в диапазоне UTF-16.
#[derive(uniffi::Record)]
pub struct ChatStyleSpan {
    pub start: u32,           // Первый индекс включительно.
    pub end: u32,             // Последний индекс исключительно.
    pub style: ChatTextStyle, // Сочетается с другими начертаниями.
}

/// Нативная проекция тела для отображения в Android без ссылочных действий.
#[derive(uniffi::Record)]
pub struct ChatStyledText {
    pub text: String,              // Видимый текст без HTML и скрытых частей.
    pub spans: Vec<ChatStyleSpan>, // Границы начертания в тексте.
}

/// Преобразует уже видимый Markdown, не читая историю или другие данные профиля.
#[uniffi::export]
pub fn render_chat_formatting(markdown: String) -> ChatStyledText {
    let rendered = render_inline_markdown(&markdown);
    ChatStyledText {
        text: rendered.text,
        spans: rendered
            .spans
            .into_iter()
            .map(|span| ChatStyleSpan {
                start: span.start,
                end: span.end,
                style: match span.style {
                    InlineTextStyle::Bold => ChatTextStyle::Bold,
                    InlineTextStyle::Italic => ChatTextStyle::Italic,
                    InlineTextStyle::Strikethrough => ChatTextStyle::Strikethrough,
                    InlineTextStyle::Code => ChatTextStyle::Code,
                },
            })
            .collect(),
    }
}
