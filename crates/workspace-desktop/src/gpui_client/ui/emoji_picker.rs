//! Рисует поиск, категории, сетку эмодзи и выбор оттенка. Возвращает выбранный текст экрану.

use std::{
    collections::{BTreeMap, VecDeque},
    ops::Range,
};

use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, ImageCache, ImageCacheError,
    ImageSource, KeyDownEvent, MouseButton, Pixels, Render, RenderImage, Resource,
    RetainAllImageCache, ScrollHandle, ScrollStrategy, Stateful, Subscription,
    UniformListScrollHandle, Window, div, img, prelude::*, px, uniform_list,
};
use serde::{Deserialize, Serialize};

use super::{
    Button, ButtonAppearance, Palette, TextInput, TextInputChanged, TextInputSubmitted, TextRole,
    label, popup,
};
use crate::gpui_client::{
    Language,
    emoji_data::{self, Emoji},
};

const TILE: Pixels = px(36.);
const TILE_IMAGE: Pixels = px(25.);
const MAX_RECENT: usize = 32;
const MAX_IMAGES: usize = 192;

const GROUP_LABELS: [&str; 9] = [
    "desktop.messenger.emoji.smileys",
    "desktop.messenger.emoji.people",
    "desktop.messenger.emoji.animals",
    "desktop.messenger.emoji.food",
    "desktop.messenger.emoji.travel",
    "desktop.messenger.emoji.activities",
    "desktop.messenger.emoji.objects",
    "desktop.messenger.emoji.symbols",
    "desktop.messenger.emoji.flags",
];

/// Эмодзи, выбранный мышью или клавиатурой.
pub struct EmojiSelection {
    pub glyph: &'static str,       // Целая строка Unicode для вставки.
    pub keyboard: bool,            // Клавиатурный выбор завершает работу со всплывающей панелью.
    tone_of: Option<&'static str>, // Базовый эмодзи, если пользователь явно выбрал оттенок.
}

/// Недавние эмодзи и предпочитаемые оттенки, которые экран может сохранить в профиле.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(in crate::gpui_client) struct EmojiUsage {
    recent: Vec<String>, // Последние вставленные последовательности, от новых к старым.
    tones: BTreeMap<String, String>, // Базовая последовательность и последний явный оттенок.
}

impl EmojiUsage {
    /// Исключает пустую запись из сохранённого файла.
    pub(in crate::gpui_client) fn is_empty(&self) -> bool {
        self.recent.is_empty() && self.tones.is_empty()
    }

    /// Обновляет список и предпочтение только после успешной вставки.
    pub(in crate::gpui_client) fn record(&mut self, selected: &EmojiSelection) {
        self.recent.retain(|glyph| glyph != selected.glyph);
        self.recent.insert(0, selected.glyph.to_owned());
        self.recent.truncate(MAX_RECENT);
        if let Some(base) = selected.tone_of {
            if base == selected.glyph {
                self.tones.remove(base);
            } else {
                self.tones
                    .insert(base.to_owned(), selected.glyph.to_owned());
            }
        }
    }

    /// Возвращает выбранный ранее оттенок, если он ещё входит в каталог.
    fn preferred(&self, emoji: &'static Emoji) -> &'static Emoji {
        self.tones
            .get(emoji.glyph)
            .and_then(|tone| emoji_data::find(tone))
            .unwrap_or(emoji)
    }
}

/// Раздел, который показан при пустом поиске.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Category {
    Recent,       // Вставки текущего профиля.
    All,          // Все группы в исходном порядке.
    Group(usize), // Номер группы Unicode.
}

/// Панель эмодзи с локальным поиском и клавиатурным обходом видимых рядов.
pub struct EmojiPicker {
    language: Language,              // Язык подписей и локального поиска.
    input: Entity<TextInput>,        // Строка поиска и фокус системного ввода.
    _changed: Subscription,          // Обновляет выдачу при изменении строки.
    _submitted: Subscription,        // Выбирает первый или активный результат по Enter в поле.
    results: Vec<&'static Emoji>,    // Текущие записи до применения сохранённого оттенка.
    usage: EmojiUsage,               // Снимок недавних и оттенков для этого экземпляра.
    category: Category,              // Категория, к которой возвращаемся после очистки поиска.
    grid: FocusHandle,               // Одна остановка Tab для виртуальной сетки.
    cursor: usize,                   // Индекс активной ячейки внутри результата.
    tones: Option<ToneSelection>,    // Развёрнутый ряд оттенков активного эмодзи.
    scroll: UniformListScrollHandle, // Позиция видимой части сетки.
    category_scroll: ScrollHandle,   // Положение горизонтального ряда категорий.
    tone_scroll: ScrollHandle,       // Положение горизонтального ряда оттенков.
    images: Entity<EmojiImageCache>, // Общий кеш изображений всех видимых рядов.
}

/// Варианты оттенка и выделенная кнопка внутри ряда.
struct ToneSelection {
    base: &'static str,            // Базовый эмодзи для сохранения предпочтения.
    variants: Vec<&'static Emoji>, // Полные последовательности, начиная с базовой.
    cursor: usize,                 // Активный вариант для стрелок и Enter.
}

impl EventEmitter<EmojiSelection> for EmojiPicker {}

impl EmojiPicker {
    /// Ширина панели, при которой помещается десять ячеек.
    pub const WIDTH: Pixels = px(384.);

    /// Создаёт панель для самостоятельного использования, например в галерее.
    pub fn new(language: Language, cx: &mut Context<Self>) -> Self {
        Self::with_usage(language, EmojiUsage::default(), cx)
    }

    /// Подключает клавиши поля поиска при самостоятельном запуске компонента.
    pub fn bind_keys(app: &mut App) {
        TextInput::bind_keys(app);
    }

    /// Создаёт панель с историей текущего владельца.
    pub(in crate::gpui_client) fn with_usage(
        language: Language,
        usage: EmojiUsage,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(
                "emoji-search",
                language.tr("desktop.messenger.emoji.search"),
                false,
                cx,
            )
        });
        let changed = cx.subscribe(&input, |view, _, _: &TextInputChanged, cx| {
            view.update_results(cx);
        });
        let submitted = cx.subscribe(&input, |view, _, _: &TextInputSubmitted, cx| {
            view.choose_current(true, cx);
        });
        let category = if usage.recent.is_empty() {
            Category::All
        } else {
            Category::Recent
        };
        let cache = RetainAllImageCache::new(cx);
        let results = match category {
            Category::Recent => usage
                .recent
                .iter()
                .filter_map(|glyph| emoji_data::find(glyph))
                .collect(),
            _ => emoji_data::entries().iter().collect(),
        };
        Self {
            language,
            input,
            _changed: changed,
            _submitted: submitted,
            results,
            usage,
            category,
            grid: cx.focus_handle().tab_stop(true),
            cursor: 0,
            tones: None,
            scroll: UniformListScrollHandle::new(),
            category_scroll: ScrollHandle::new(),
            tone_scroll: ScrollHandle::new(),
            images: cx.new(|_| EmojiImageCache {
                cache,
                order: VecDeque::new(),
            }),
        }
    }

    /// Переводит фокус к поиску после открытия или переключения вкладки.
    pub fn focus_entry(&self, window: &mut Window, app: &App) {
        self.input.read(app).focus(window);
    }

    /// Запоминает успешный выбор и обновляет ряд недавних при его показе.
    pub fn record_selection(&mut self, selection: &EmojiSelection, cx: &mut Context<Self>) {
        self.usage.record(selection);
        if self.showing_recent(cx) {
            self.results = self
                .usage
                .recent
                .iter()
                .filter_map(|glyph| emoji_data::find(glyph))
                .collect();
            self.cursor = 0;
        }
        cx.notify();
    }

    /// Возвращает true, если Escape ушёл на закрытие ряда оттенков.
    pub(in crate::gpui_client) fn dismiss_tones(&mut self, cx: &mut Context<Self>) -> bool {
        if self.tones.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Проверяет, что на экране история, а не результаты поиска.
    fn showing_recent(&self, app: &App) -> bool {
        self.category == Category::Recent && self.input.read(app).text().trim().is_empty()
    }

    /// Обновляет выдачу при наборе запроса или выборе категории.
    fn update_results(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).text().trim();
        self.results = if query.is_empty() {
            match self.category {
                Category::Recent => self
                    .usage
                    .recent
                    .iter()
                    .filter_map(|glyph| emoji_data::find(glyph))
                    .collect(),
                Category::All => emoji_data::entries().iter().collect(),
                Category::Group(group) => emoji_data::entries()
                    .iter()
                    .filter(|emoji| emoji.group == group)
                    .collect(),
            }
        } else {
            emoji_data::search(query, self.language)
        };
        self.cursor = 0;
        self.tones = None;
        if !self.results.is_empty() {
            self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    /// Считает число полных ячеек в ряду с учётом внутренних полей.
    fn columns(window: &Window) -> usize {
        let width = Self::WIDTH.min(window.viewport_size().width - px(8.));
        ((width - px(18.)) / TILE).floor().max(1.) as usize
    }

    /// Применяет сохранённый оттенок к базовому эмодзи вне раздела недавних.
    fn displayed(&self, emoji: &'static Emoji, app: &App) -> &'static Emoji {
        if self.showing_recent(app) || self.input.read(app).text().trim() == emoji.glyph {
            emoji
        } else {
            self.usage.preferred(emoji)
        }
    }

    /// Открывает варианты активной ячейки и переводит фокус к её клавишам.
    fn open_tones(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(emoji) = self.results.get(index) else {
            return;
        };
        let variants = emoji.variants();
        let Some(base) = variants.first().map(|emoji| emoji.glyph) else {
            return;
        };
        let glyph = self.displayed(emoji, cx).glyph;
        let cursor = variants
            .iter()
            .position(|emoji| emoji.glyph == glyph)
            .unwrap_or(0);
        self.cursor = index;
        self.tones = Some(ToneSelection {
            base,
            variants,
            cursor,
        });
        self.tone_scroll.scroll_to_item(cursor);
        self.grid.focus(window);
        cx.notify();
    }

    /// Возвращает экрану активный вариант тона или активную ячейку сетки.
    fn choose_current(&mut self, keyboard: bool, cx: &mut Context<Self>) {
        if let Some(tones) = self.tones.take() {
            cx.emit(EmojiSelection {
                glyph: tones.variants[tones.cursor].glyph,
                keyboard,
                tone_of: Some(tones.base),
            });
            cx.notify();
        } else if let Some(emoji) = self.results.get(self.cursor) {
            cx.emit(EmojiSelection {
                glyph: self.displayed(emoji, cx).glyph,
                keyboard,
                tone_of: None,
            });
            cx.notify();
        }
    }

    /// Обрабатывает стрелки в сетке и варианты тона, пока поиск не ведёт IME-композицию.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let in_grid = self.grid.is_focused(window);
        let input = self.input.read(cx);
        if input.is_composing() || self.results.is_empty() {
            return;
        }
        if !in_grid && input.is_focused(window) && key == "down" && !modifiers.modified() {
            self.grid.focus(window);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if !in_grid {
            return;
        }
        if key == "down"
            && modifiers.alt
            && !modifiers.control
            && !modifiers.platform
            && !modifiers.shift
        {
            self.open_tones(self.cursor, window, cx);
            cx.stop_propagation();
            return;
        }
        if modifiers.modified() {
            return;
        }
        if key == "escape" && self.dismiss_tones(cx) {
            cx.stop_propagation();
            return;
        }
        if key == "enter" || key == "space" {
            if !event.is_held {
                self.choose_current(true, cx);
            }
            cx.stop_propagation();
            return;
        }
        if let Some(tones) = &mut self.tones {
            tones.cursor = match key {
                "left" => tones.cursor.saturating_sub(1),
                "right" => (tones.cursor + 1).min(tones.variants.len() - 1),
                _ => return,
            };
            self.tone_scroll.scroll_to_item(tones.cursor);
        } else {
            let columns = Self::columns(window);
            self.cursor = match key {
                "left" => self.cursor.saturating_sub(1),
                "right" => (self.cursor + 1).min(self.results.len() - 1),
                "up" => self.cursor.saturating_sub(columns),
                "down" => (self.cursor + columns).min(self.results.len() - 1),
                _ => return,
            };
            self.scroll
                .scroll_to_item(self.cursor / columns, ScrollStrategy::Center);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Показывает категории в прокручиваемом ряду с обычными кнопками Tab.
    fn categories(&self, palette: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let target = cx.weak_entity();
        let categories = [
            (Category::Recent, "desktop.messenger.emoji.recent"),
            (Category::All, "desktop.messenger.emoji.all"),
        ]
        .into_iter()
        .chain(
            emoji_data::groups()
                .iter()
                .enumerate()
                .zip(GROUP_LABELS)
                .map(|((group, _), key)| (Category::Group(group), key)),
        );
        div()
            .id("emoji-categories")
            .flex()
            .flex_none()
            .w_full()
            .min_w_0()
            .gap_1()
            .overflow_x_scroll()
            .track_scroll(&self.category_scroll)
            .px_2()
            .children(categories.enumerate().map(|(index, (category, key))| {
                let mut button = Button::new(("emoji-category", index), self.language.tr(key));
                button.appearance = ButtonAppearance::Ghost;
                let target = target.clone();
                button
                    .render(palette, None, move |_, app| {
                        let _ = target.update(app, |view, cx| {
                            view.category = category;
                            view.update_results(cx);
                        });
                    })
                    .h(px(30.))
                    .flex_none()
                    .when(self.category == category, |button| {
                        button.bg(palette.card_selected)
                    })
                    .debug_selector(move || format!("emoji-category-{index}"))
            }))
    }

    /// Отрисовывает несколько ячеек одного видимого ряда.
    fn row(
        &self,
        row: usize,
        columns: usize,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let start = row * columns;
        let end = (start + columns).min(self.results.len());
        div()
            .h(TILE)
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .children((start..end).map(|index| {
                let original = self.results[index];
                let emoji = self.displayed(original, cx);
                self.tile(
                    "emoji-tile",
                    index,
                    emoji,
                    palette,
                    self.cursor == index && self.grid.is_focused(window),
                )
                .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    view.cursor = index;
                    view.tones = None;
                    view.grid.focus(window);
                    view.choose_current(matches!(event, ClickEvent::Keyboard(_)), cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, _, window, cx| {
                        view.open_tones(index, window, cx);
                    }),
                )
            }))
    }

    /// Рисует плитку с ресурсом из сборки и локализованной подсказкой.
    fn tile(
        &self,
        id: &'static str,
        index: usize,
        emoji: &'static Emoji,
        palette: Palette,
        active: bool,
    ) -> Stateful<Div> {
        let name = emoji.name(self.language);
        let glyph = emoji.glyph;
        let source = Resource::Embedded(format!("emoji/{glyph}").into());
        div()
            .id((id, index))
            .size(TILE)
            .flex_none()
            .rounded(px(7.))
            .border_1()
            .border_color(if active {
                palette.focus
            } else {
                gpui::transparent_black()
            })
            .when(active, |tile| tile.bg(palette.card_selected))
            .hover(|style| style.bg(palette.card_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(ImageSource::Resource(source))
                    // Виртуальный список раскладывает видимые ряды после обычной раскладки панели.
                    .image_cache(&self.images)
                    .size(TILE_IMAGE)
                    .with_fallback(move || div().child(glyph).into_any_element()),
            )
            .tooltip(move |_, app| popup::tooltip(palette, name.into(), app))
            .debug_selector(move || format!("{id}-{index}"))
    }

    /// Отрисовывает ряд оттенков и возвращает выбор в общую обработку.
    fn tone_row(
        &self,
        tones: &ToneSelection,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id("emoji-tone-row")
            .flex()
            .flex_none()
            .px_2()
            .overflow_x_scroll()
            .track_scroll(&self.tone_scroll)
            .children(tones.variants.iter().enumerate().map(|(index, &emoji)| {
                self.tile("emoji-tone", index, emoji, palette, index == tones.cursor)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(tones) = &mut view.tones {
                            tones.cursor = index;
                            view.choose_current(false, cx);
                        }
                    }))
            }))
    }
}

impl Render for EmojiPicker {
    /// Показывает поиск, панель категорий и только видимые строки сетки.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let columns = Self::columns(window);
        let mut tone_button = Button::new(
            "emoji-open-tones",
            self.language.tr("desktop.messenger.emoji.tones"),
        );
        tone_button.appearance = ButtonAppearance::Ghost;
        let target = cx.weak_entity();
        let has_variants = self
            .results
            .get(self.cursor)
            .is_some_and(|emoji| !emoji.variants().is_empty());
        let grid = uniform_list(
            "emoji-grid",
            self.results.len().div_ceil(columns),
            cx.processor(move |view, rows: Range<usize>, window, cx| {
                rows.map(|row| view.row(row, columns, palette, window, cx))
                    .collect()
            }),
        )
        .track_scroll(self.scroll.clone())
        .size_full();
        let search_empty = self.input.read(cx).text().trim().is_empty();
        let footer = self.results.get(self.cursor).map(|emoji| {
            let emoji = self.displayed(emoji, cx);
            div()
                .h(px(33.))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .px_2()
                .child(super::ellipsized_label(
                    palette,
                    TextRole::Caption,
                    emoji.name(self.language),
                ))
                .when(has_variants, |footer| {
                    footer.child(
                        tone_button
                            .render(palette, None, move |window, app| {
                                let _ = target.update(app, |view, cx| {
                                    view.open_tones(view.cursor, window, cx)
                                });
                            })
                            .h(px(28.))
                            .flex_none(),
                    )
                })
        });
        div()
            .id("emoji-picker")
            .debug_selector(|| "emoji-picker".into())
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::key_down))
            .child(div().px_2().py_2().flex_none().child(self.input.clone()))
            .when(search_empty, |panel| {
                panel.child(self.categories(palette, cx))
            })
            .child(
                div()
                    .id("emoji-grid-focus")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .track_focus(&self.grid)
                    .tab_stop(!self.results.is_empty())
                    .children(
                        self.tones
                            .as_ref()
                            .map(|tones| self.tone_row(tones, palette, cx)),
                    )
                    .child(div().flex_1().min_h_0().child(if self.results.is_empty() {
                        label(
                            palette,
                            TextRole::Caption,
                            self.language.tr("desktop.messenger.emoji.empty"),
                        )
                        .px_2()
                        .py_3()
                        .into_any_element()
                    } else {
                        grid.into_any_element()
                    })),
            )
            .children(footer)
    }
}

/// Держит ограниченное число картинок, отдавая загрузку и очистку текстур GPUI.
struct EmojiImageCache {
    cache: Entity<RetainAllImageCache>, // Фоновый декодер и загруженные текстуры GPUI.
    order: VecDeque<Resource>,          // Порядок использования от старых к новым.
}

impl ImageCache for EmojiImageCache {
    /// Поднимает картинку в кеше и освобождает самую старую при превышении лимита.
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        app: &mut App,
    ) -> Option<Result<std::sync::Arc<RenderImage>, ImageCacheError>> {
        self.order.retain(|item| item != resource);
        self.order.push_back(resource.clone());
        let evicted = if self.order.len() > MAX_IMAGES {
            self.order.pop_front()
        } else {
            None
        };
        self.cache.update(app, |cache, cx| {
            if let Some(evicted) = evicted {
                cache.remove(&evicted, window, cx);
            }
            cache.load(resource, window, cx)
        })
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext};

    /// Удерживает панель и записывает выбор как потребитель рабочего API.
    struct PickerTest {
        picker: Entity<EmojiPicker>, // Панель, которая получает реальные действия GPUI.
        selected: Vec<&'static str>, // Вставки в порядке выбора.
    }

    impl Render for PickerTest {
        /// Оставляет компоненту размеры обычного всплывающего окна.
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(EmojiPicker::WIDTH)
                .h(px(432.))
                .child(self.picker.clone())
        }
    }

    /// Поиск и мышь возвращают целый символ, а прокрутка строит только видимые ряды.
    #[gpui::test]
    fn emoji_picker_search_and_visible_tiles(cx: &mut TestAppContext) {
        cx.update(EmojiPicker::bind_keys);
        let (root, ui) = cx.add_window_view(|window, cx| {
            let picker = cx.new(|cx| EmojiPicker::new(Language::Ru, cx));
            picker.read(cx).focus_entry(window, cx);
            cx.subscribe(
                &picker,
                |view: &mut PickerTest, picker, selection: &EmojiSelection, cx| {
                    view.selected.push(selection.glyph);
                    picker.update(cx, |picker, cx| picker.record_selection(selection, cx));
                },
            )
            .detach();
            PickerTest {
                picker,
                selected: Vec::new(),
            }
        });
        ui.run_until_parked();
        assert!(ui.debug_bounds("emoji-tile-0").is_some());
        assert!(ui.debug_bounds("emoji-tile-500").is_none());
        ui.simulate_input(":smile:");
        ui.simulate_keystrokes("enter");
        ui.read(|app| assert_eq!(root.read(app).selected.as_slice(), ["😄"]));

        ui.update(|_, app| {
            let input = root.read(app).picker.read(app).input.clone();
            input.update(app, |input, cx| input.clear(cx));
        });
        ui.simulate_input("👍");
        ui.simulate_keystrokes("down alt-down right enter");
        ui.read(|app| assert_eq!(root.read(app).selected.as_slice(), ["😄", "👍🏻"]));

        ui.update(|window, app| {
            let picker = &root.read(app).picker.read(app);
            picker.focus_entry(window, app);
            let input = picker.input.clone();
            input.update(app, |input, cx| input.clear(cx));
        });
        ui.simulate_input("👩🏽‍💻");
        let tile = ui.debug_bounds("emoji-tile-0").unwrap();
        ui.simulate_click(tile.center(), Modifiers::none());
        ui.read(|app| assert_eq!(root.read(app).selected.as_slice(), ["😄", "👍🏻", "👩🏽‍💻"]));
    }
}
