//! Сравнивает запрос с названиями каталога одинаково во всех клиентах.

/// Нормализует запрос так же, как поиск в Desktop.
pub fn normalize_query(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Проверяет вхождение нормализованного запроса без учёта регистра.
pub fn matches(query: &str, text: &str) -> bool {
    text.to_lowercase().contains(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пробелы по краям и регистр не влияют на поиск.
    #[test]
    fn ignores_case_and_outer_whitespace() {
        let query = normalize_query("  ПРИВЕТ  ");
        assert!(matches(&query, "Привет, мир"));
        assert!(!matches(&query, "Другая тема"));
    }
}
