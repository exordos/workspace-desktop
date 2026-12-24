//! Преобразует структурные цитаты Core в карточки сообщения Android.

use std::collections::HashMap;

use uuid::Uuid;
use workspace_core::{
    messenger::quote::{self, Block},
    storage::HistoryMessage,
};

/// Подтверждённое содержимое карточки цитаты из текущего окна.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ChatQuoteEntry {
    pub source_id: String,       // UUID оригинала из разобранной ссылки.
    pub author: Option<String>,  // Подпись ссылки при доступном оригинале.
    pub excerpt: Option<String>, // Короткий текст проверенного оригинала из текущей темы.
}

/// Нейтральная подпись для совместимых ссылок, когда справочник не подтвердил имя.
pub(super) const UNKNOWN_QUOTE_AUTHOR: &str = "…";

/// Отделяет цитаты от тела. Для карточек читает только строки загруженного окна.
pub(super) fn project_quotes(
    markdown: Option<&str>,
    topic: Uuid,
    sources: &HashMap<Uuid, &HistoryMessage>,
) -> (Option<String>, Vec<ChatQuoteEntry>) {
    let Some(markdown) = markdown else {
        return (None, Vec::new());
    };
    let mut body = Vec::new();
    let mut quotes = Vec::new();
    for block in quote::blocks(markdown) {
        match block {
            Block::Text(text) => body.push(text),
            Block::Quote(reference) => {
                let original = sources
                    .get(&reference.message_id)
                    .filter(|message| message.topic_id == topic && message.read_eligible())
                    .and_then(|message| message.body.markdown());
                let author = original
                    .is_some()
                    .then_some(reference.author)
                    .filter(|name| name != UNKNOWN_QUOTE_AUTHOR);
                let excerpt = original.and_then(|original| {
                    // Сначала убираем вложенные ссылки, затем проверяем сам выделенный текст.
                    let body = quote::blocks(original)
                        .into_iter()
                        .filter_map(|block| match block {
                            Block::Text(text) => Some(text),
                            Block::Quote(_) => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    let text = match reference.fragment.as_deref() {
                        Some(fragment) if body.contains(fragment) => fragment,
                        Some(_) => return None,
                        None => &body,
                    };
                    let excerpt: String = text.trim().chars().take(180).collect();
                    (!excerpt.is_empty()).then_some(excerpt)
                });
                quotes.push(ChatQuoteEntry {
                    source_id: reference.message_id.to_string(),
                    author,
                    excerpt,
                });
            }
        }
    }
    (Some(body.join("\n\n")), quotes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Недоступный оригинал оставляет карточку без имени и текста из параметров ссылки.
    #[test]
    fn hides_fragments_and_labels_from_unavailable_quote_sources() {
        let id = Uuid::from_u128(1);
        let label = quote::reference(id, "Непроверенный автор", Some("Скрытый текст"));
        let markdown = format!("До цитаты\n\n{label}\n\nПосле цитаты");
        let (body, quotes) = project_quotes(Some(&markdown), Uuid::from_u128(2), &HashMap::new());
        assert_eq!(body.as_deref(), Some("До цитаты\n\nПосле цитаты"));
        assert_eq!(
            quotes,
            [ChatQuoteEntry {
                source_id: id.to_string(),
                author: None,
                excerpt: None
            }]
        );
    }
}
