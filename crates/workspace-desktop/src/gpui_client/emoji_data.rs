//! Читает встроенный каталог Unicode и отдаёт записи, варианты оттенков и картинки Noto.
//! Сначала описаны поля записи, затем разбор каталога и поиск по локализованным именам.

use std::{collections::HashMap, ops::Range, sync::LazyLock};

use workspace_core::messenger::quick_reactions::reaction_glyph;

use super::Language;

const METADATA: &str = include_str!("../../assets/emoji/catalog.tsv");
static IMAGES: &[u8] = include_bytes!("../../assets/emoji/images.bin");
static CATALOG: LazyLock<Catalog> = LazyLock::new(Catalog::load);
const EMOJI_STYLE: char = '\u{fe0f}';

/// Плитка каталога. Unicode хранится отдельно от диапазона PNG в пакете.
pub(super) struct Emoji {
    pub glyph: &'static str, // Полная последовательность для вставки и копирования.
    pub group: usize,        // Индекс группы от нуля, в порядке Unicode.
    base: usize,             // Индекс записи с обычным оттенком, для неё же это свой индекс.
    image: Range<usize>,     // Байты одной PNG-картинки в общем пакете.
    en: &'static str,        // Английское имя из CLDR или Unicode.
    ru: &'static str,        // Русское имя из CLDR. Пустое означает запасное английское имя.
    english_terms: SearchText, // Подготовленные имя и слова для поиска на английском.
    russian_terms: SearchText, // Подготовленные имя и слова для поиска на русском.
}

impl Emoji {
    /// Возвращает название на языке аккаунта с запасным английским именем.
    pub(super) fn name(&self, language: Language) -> &'static str {
        if uses_russian(language) && !self.ru.is_empty() {
            self.ru
        } else {
            self.en
        }
    }

    /// Отдаёт сам эмодзи и варианты оттенков. Пустой список означает, что выбора нет.
    pub(super) fn variants(&self) -> Vec<&'static Self> {
        let range = CATALOG.variant_ranges[self.base].clone();
        if range.is_empty() {
            return Vec::new();
        }
        std::iter::once(&CATALOG.rows[self.base])
            .chain(&CATALOG.rows[range])
            .collect()
    }

    /// Отдаёт сжатый PNG из сборки. Плитка декодирует его при показе.
    pub(super) fn png(&self) -> &'static [u8] {
        &IMAGES[self.image.clone()]
    }
}

/// Каталог в порядке Unicode с быстрым доступом по последовательности.
struct Catalog {
    groups: Vec<&'static str>,         // Ключи групп для подписей интерфейса.
    rows: Vec<Emoji>,                  // Сначала обычные эмодзи, затем варианты каждого из них.
    base_count: usize,                 // Число плиток до вариантов оттенков.
    variant_ranges: Vec<Range<usize>>, // Диапазон вариантов по индексу обычной плитки.
    glyphs: HashMap<&'static str, usize>, // Точная Unicode-последовательность и индекс записи.
    without_selectors: HashMap<String, usize>, // Записи со знаком показа, которые можно найти без него.
}

impl Catalog {
    /// Разбирает данные один раз при первом открытии. Генератор и тест проверяют формат пакета.
    fn load() -> Self {
        let mut lines = METADATA.lines();
        let groups = lines.next().expect("emoji groups").split('\t').collect();
        let base_count = number(lines.next().expect("emoji base count"));
        let mut glyphs = HashMap::new();
        let mut without_selectors = HashMap::new();
        let mut variant_ranges = vec![0..0; base_count];
        let mut rows = Vec::new();
        for (index, line) in lines.enumerate() {
            let mut fields = line.split('\t');
            let mut next = || fields.next().expect("emoji catalog column");
            let glyph = next();
            let group = number(next());
            let base = number(next());
            let image = number(next())..number(next());
            let en = next();
            let ru = next();
            let en_keywords = next();
            let ru_keywords = next();

            if index >= base_count {
                let range = &mut variant_ranges[base];
                if range.start == range.end {
                    range.start = index;
                }
                range.end = index + 1;
            }
            glyphs.insert(glyph, index);
            if glyph.contains(EMOJI_STYLE) {
                without_selectors.insert(glyph.replace(EMOJI_STYLE, ""), index);
            }
            rows.push(Emoji {
                glyph,
                group,
                base,
                image,
                en,
                ru,
                english_terms: SearchText::new(en, en_keywords),
                russian_terms: SearchText::new(ru, ru_keywords),
            });
        }
        Self {
            groups,
            rows,
            base_count,
            variant_ranges,
            glyphs,
            without_selectors,
        }
    }
}

/// Нижний регистр имени и ключевых слов для одного языка.
struct SearchText {
    name: String,     // Имя для точного совпадения, префикса и части слова.
    keywords: String, // Список ключевых слов через пробел.
}

impl SearchText {
    /// Готовит строки при первом чтении каталога, чтобы ввод запроса их не пересчитывал.
    fn new(name: &str, keywords: &str) -> Self {
        Self {
            name: normalized(name),
            keywords: normalized(keywords),
        }
    }

    /// Даёт меньший ранг точному имени, затем началу имени, фрагменту и ключевым словам.
    fn rank(&self, query: &str, words: &[&str]) -> Option<u8> {
        if self.name == query {
            Some(0)
        } else if self.name.starts_with(query) {
            Some(1)
        } else if self.name.contains(query) {
            Some(2)
        } else if words
            .iter()
            .all(|word| self.name.contains(word) || self.keywords.contains(word))
        {
            Some(3)
        } else {
            None
        }
    }
}

/// Возвращает ключи категорий в порядке Unicode. Подписи переводит панель.
pub(super) fn groups() -> &'static [&'static str] {
    &CATALOG.groups
}

/// Даёт по одной базовой плитке для каждого эмодзи в порядке Unicode.
pub(super) fn entries() -> &'static [Emoji] {
    &CATALOG.rows[..CATALOG.base_count]
}

/// Находит эмодзи или вариант. Для показа распознаёт формы без селектора эмодзи.
pub(super) fn find(glyph: &str) -> Option<&'static Emoji> {
    let index = CATALOG
        .glyphs
        .get(glyph)
        .or_else(|| CATALOG.without_selectors.get(glyph))
        .copied()
        .or_else(|| {
            glyph
                .contains(EMOJI_STYLE)
                .then(|| glyph.replace(EMOJI_STYLE, ""))
                .and_then(|plain| CATALOG.without_selectors.get(&plain).copied())
        })?;
    Some(&CATALOG.rows[index])
}

/// Ищет точный символ или псевдоним Workspace, затем имена и слова в обоих языках.
pub(super) fn search(query: &str, language: Language) -> Vec<&'static Emoji> {
    let query = query.trim();
    if let Some(emoji) = find(query) {
        return vec![emoji];
    }
    let alias = query.trim_matches(':');
    let exact_alias = if !alias.is_empty()
        && alias
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        find(reaction_glyph(alias).as_ref())
    } else {
        None
    };
    let normalized_query = normalized(alias);
    if normalized_query.is_empty() {
        return entries().iter().collect();
    }
    let words: Vec<_> = normalized_query.split_whitespace().collect();
    let russian_first = uses_russian(language);
    let mut ranked: Vec<_> = entries()
        .iter()
        .enumerate()
        .filter_map(|(index, emoji)| {
            let local = emoji.russian_terms.rank(&normalized_query, &words);
            let english = emoji.english_terms.rank(&normalized_query, &words);
            let rank = local
                .map(|rank| (rank, !russian_first))
                .into_iter()
                .chain(english.map(|rank| (rank, russian_first)))
                .min()?;
            Some((rank, index, emoji))
        })
        .collect();
    ranked.sort_unstable_by_key(|&(rank, index, _)| (rank, index));
    exact_alias
        .into_iter()
        .chain(
            ranked
                .into_iter()
                .map(|(_, _, emoji)| emoji)
                .filter(|emoji| exact_alias.is_none_or(|exact| exact.glyph != emoji.glyph)),
        )
        .collect()
}

/// Готовит строку поиска без регистра. Русское ё и е сравниваются как одна буква.
fn normalized(value: &str) -> String {
    value
        .chars()
        .flat_map(char::to_lowercase)
        .map(|character| if character == 'ё' { 'е' } else { character })
        .collect()
}

/// Определяет русский язык, включая региональный код аккаунта.
fn uses_russian(language: Language) -> bool {
    language.code().split('-').next() == Some("ru")
}

/// Читает число из проверяемого генератором каталога.
fn number(value: &str) -> usize {
    value.parse().expect("emoji catalog number")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет весь встроенный пакет, включая флаги, длинные последовательности и варианты.
    #[test]
    fn packaged_emoji_images_cover_qualified_catalog() {
        assert_eq!(CATALOG.rows.len(), 3963);
        assert_eq!(CATALOG.glyphs.len(), CATALOG.rows.len());
        assert_eq!(groups().len(), 9);
        for emoji in &CATALOG.rows {
            assert!(emoji.group < groups().len(), "{}", emoji.glyph);
            assert!(!emoji.name(Language::Ru).is_empty(), "{}", emoji.glyph);
            assert!(!emoji.name(Language::En).is_empty(), "{}", emoji.glyph);
            let image = image::load_from_memory_with_format(emoji.png(), image::ImageFormat::Png)
                .unwrap_or_else(|error| panic!("{}: {error}", emoji.glyph));
            assert_eq!((image.width(), image.height()), (64, 64), "{}", emoji.glyph);
            assert!(
                image.to_rgba8().pixels().any(|pixel| pixel[3] != 0),
                "{}",
                emoji.glyph
            );
        }
        for glyph in [
            "👩🏽‍💻",
            "🇺🇦",
            "1️⃣",
            "❤️",
            "🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
        ] {
            assert_eq!(find(glyph).unwrap().glyph, glyph);
        }
        assert_eq!(find("❤").unwrap().glyph, "❤️");
        assert!(find("❤\u{fe0e}").is_none());
    }

    /// Проверяет локализованные запросы, псевдоним Workspace и выбор составного оттенка.
    #[test]
    fn finds_names_aliases_and_skin_tones() {
        assert_eq!(search(":smile:", Language::Ru)[0].glyph, "😄");
        assert_eq!(search("ракета", Language::Ru)[0].glyph, "🚀");
        assert_eq!(search("rocket", Language::Ru)[0].glyph, "🚀");
        assert_eq!(search("👍🏽", Language::En)[0].glyph, "👍🏽");
        assert!(search("qzwxvqbpi", Language::En).is_empty());
        assert!(find("🚀").unwrap().variants().is_empty());

        let options: Vec<_> = find("👍🏽")
            .unwrap()
            .variants()
            .into_iter()
            .map(|emoji| emoji.glyph)
            .collect();
        assert_eq!(options, ["👍", "👍🏻", "👍🏼", "👍🏽", "👍🏾", "👍🏿"]);
        let mixed = find("🫱🏻‍🫲🏿").unwrap().variants();
        assert_eq!(mixed[0].glyph, "🤝");
        assert_eq!(mixed.len(), 26);
    }
}
