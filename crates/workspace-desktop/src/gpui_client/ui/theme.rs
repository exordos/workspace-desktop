//! Подключает палитры Workspace к режиму текущего окна и задаёт общие радиусы и роли текста.

use gpui::{
    App, Bounds, Div, FontWeight, HighlightStyle, Hsla, Pixels, ShapedLine, SharedString,
    TextStyle, Window, WindowAppearance, canvas, div, prelude::*, px, rgb,
};

use unicode_segmentation::UnicodeSegmentation;

use super::super::preferences::{Preferences, appearance::ThemeChoice};

mod workspace_palettes;

/// Радиус панелей рабочего окна, строк каталога и меню действий.
pub(in crate::gpui_client) const PANEL_RADIUS: Pixels = px(6.);
/// Радиус композера, диалога, всплывающей панели и подсказки.
pub(in crate::gpui_client) const SURFACE_RADIUS: Pixels = px(10.);
/// Радиус внешних углов пузыря сообщения.
pub(super) const MESSAGE_BUBBLE_RADIUS: Pixels = px(18.);
pub(in crate::gpui_client) const MESSAGE_BUBBLE_MAX_WIDTH: Pixels = px(680.);
/// Радиус компактных кнопок и полей ввода UI-кита.
pub(super) const CONTROL_RADIUS: Pixels = px(8.);
/// Толщина обычной и резервной границы компонентов UI-кита.
pub(in crate::gpui_client) const CONTROL_BORDER: Pixels = px(1.);
/// Высота стандартного компактного контрола и ширина кнопки с одной иконкой.
pub(super) const COMPACT_CONTROL_SIZE: Pixels = px(32.);
/// Горизонтальный отступ компактной кнопки и поля.
pub(super) const COMPACT_CONTROL_INSET: Pixels = px(8.);

/// Режим оформления окна Workspace.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ThemeMode {
    #[default]
    Light, // Светлая палитра.
    Dark, // Тёмная палитра.
}

impl From<WindowAppearance> for ThemeMode {
    /// Выбирает палитру по оформлению, которое сообщает macOS.
    fn from(value: WindowAppearance) -> Self {
        match value {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Dark,
        }
    }
}

/// Цвета активной палитры и видимость рамки фокуса для текущей отрисовки.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub background: Hsla,       // Фон окна и нейтральная подложка аватара.
    pub surface: Hsla,          // Верхняя панель, сайдбар и внешняя поверхность редактора.
    pub card: Hsla,             // Обычная строка или нейтральная кнопка.
    pub card_hover: Hsla,       // Строка чата под указателем.
    pub card_selected: Hsla,    // Выбранная строка чата или нажатая карточка.
    pub field: Hsla,            // Внутренний фон поля ввода.
    pub text: Hsla,             // Основной текст.
    pub text_secondary: Hsla,   // Второстепенный текст.
    pub text_muted: Hsla,       // Подсказка поля и неактивная подпись.
    pub accent: Hsla,           // Кнопка основного действия.
    pub focus: Hsla,            // Контрастная рамка клавиатурного фокуса.
    pub accent_soft: Hsla,      // Подложка мягкого акцента.
    pub on_accent: Hsla,        // Текст на кнопке основного действия.
    pub danger: Hsla,           // Ошибка или опасное действие.
    pub border: Hsla,           // Граница панелей и элементов.
    pub unread: Hsla,           // Бейдж непрочитанного.
    pub unread_muted: Hsla,     // Счётчик приглушённого разговора.
    pub badge_text: Hsla,       // Контрастный текст синего бейджа.
    pub muted_badge_text: Hsla, // Символы на приглушённом бейдже.
    pub message: Hsla,          // Фон входящего сообщения.
    pub message_own: Hsla,      // Фон исходящего сообщения.
    pub message_time: Hsla,     // Время в пузыре сообщения.
    pub icon: Hsla,             // Цвет обычной иконки.
    pub disabled: Hsla,         // Иконка недоступного действия.
    pub icon_hover: Hsla,       // Иконка под указателем.
    pub icon_hover_fill: Hsla,  // Цвет подложки кнопки раздела до применения прозрачности.
    pub presence_online: Hsla,  // Индикатор «В сети».
    pub presence_away: Hsla,    // Индикатор «Отошёл».
    pub(in crate::gpui_client) keyboard_focus_visible: bool, // Можно показать рамку у элемента с фокусом.
}

impl Palette {
    /// Берёт оформление и видимость рамки фокуса из текущего окна.
    pub(in crate::gpui_client) fn for_window(window: &Window, app: &App) -> Self {
        let system = ThemeMode::from(window.appearance());
        let palette = if app.try_global::<Preferences>().is_some() {
            let preferences = &Preferences::read(app).appearance;
            let mode = match preferences.theme {
                ThemeChoice::Light => ThemeMode::Light,
                ThemeChoice::Dark => ThemeMode::Dark,
                ThemeChoice::System => system,
            };
            workspace_palettes::workspace_palette(mode, preferences.palette)
        } else {
            Self::for_mode(system)
        };
        palette.with_window_input(window, app)
    }

    /// Добавляет способ ввода окна к выбранной палитре, например в галерее двух тем.
    pub fn with_window_input(mut self, window: &Window, app: &App) -> Self {
        self.keyboard_focus_visible = super::focus::is_visible(window, app);
        self
    }

    /// Проверяет, надо ли рисовать рамки у элементов с фокусом.
    pub fn keyboard_focus_visible(&self) -> bool {
        self.keyboard_focus_visible
    }

    /// Возвращает рабочую палитру для темы окна или галереи.
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self {
                background: rgb(0xe8f0f5).into(),
                surface: rgb(0xffffff).into(),
                card: rgb(0xeff5fb).into(),
                card_hover: rgb(0xe4edf7).into(),
                card_selected: rgb(0xd5e5f6).into(),
                field: rgb(0xf0f6fc).into(),
                text: rgb(0x1a2330).into(),
                text_secondary: rgb(0x526176).into(),
                text_muted: rgb(0x8d9bae).into(),
                accent: rgb(0x6f90d8).into(),
                focus: rgb(0x385fae).into(),
                accent_soft: rgb(0xdce8fb).into(),
                on_accent: rgb(0x101a28).into(),
                danger: rgb(0xc4241c).into(),
                border: rgb(0xd3dfec).into(),
                unread: rgb(0x6f90d8).into(),
                unread_muted: rgb(0x9ca9bb).into(),
                badge_text: rgb(0x101a28).into(),
                muted_badge_text: rgb(0x101a28).into(),
                message: rgb(0xffffff).into(),
                message_own: rgb(0xdbe8f8).into(),
                message_time: rgb(0x526176).into(),
                icon: rgb(0x8d9bae).into(),
                disabled: rgb(0xb8c3d1).into(),
                icon_hover: rgb(0x1a2330).into(),
                icon_hover_fill: rgb(0xdce8fb).into(),
                presence_online: rgb(0x26c038).into(),
                presence_away: rgb(0xff8900).into(),
                keyboard_focus_visible: false,
            },
            ThemeMode::Dark => Self {
                background: rgb(0x15181d).into(),
                surface: rgb(0x232c38).into(),
                card: rgb(0x243040).into(),
                card_hover: rgb(0x30465d).into(),
                card_selected: rgb(0x30465d).into(),
                field: rgb(0x232c38).into(),
                text: rgb(0xf7fbff).into(),
                text_secondary: rgb(0xb4c3d4).into(),
                text_muted: rgb(0x748396).into(),
                accent: rgb(0x7d9ddf).into(),
                focus: rgb(0xa6c0f4).into(),
                accent_soft: rgb(0x2f3f66).into(),
                on_accent: rgb(0x111823).into(),
                danger: rgb(0xff8777).into(),
                border: rgb(0x394a61).into(),
                unread: rgb(0x6f8fda).into(),
                unread_muted: rgb(0x646f7f).into(),
                badge_text: rgb(0x111823).into(),
                muted_badge_text: rgb(0xffffff).into(),
                message: rgb(0x323c4a).into(),
                message_own: rgb(0x2a3a50).into(),
                message_time: rgb(0xb4c3d4).into(),
                icon: rgb(0x748396).into(),
                disabled: rgb(0x4b596a).into(),
                icon_hover: rgb(0xaab9cc).into(),
                icon_hover_fill: rgb(0xaab9cc).into(),
                presence_online: rgb(0x26c038).into(),
                presence_away: rgb(0xff8900).into(),
                keyboard_focus_visible: false,
            },
        }
    }
}

/// Переводит цвет sRGB в относительную яркость для расчёта контраста.
pub(super) fn relative_luminance(color: Hsla) -> f32 {
    let color = color.to_rgb();
    [color.r, color.g, color.b]
        .into_iter()
        .zip([0.2126, 0.7152, 0.0722])
        .map(|(channel, weight)| {
            let linear = if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            };
            linear * weight
        })
        .sum()
}

/// Размер, вес и базовый цвет текста по роли.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextRole {
    Heading,        // Заголовок панели.
    ProfileHeading, // Крупное имя в карточке профиля.
    Label,          // Название строки или элемента.
    Body,           // Текст сообщения или поля.
    Caption,        // Подпись, время или превью.
    Initials,       // Инициалы внутри компактного аватара.
    Badge,          // Число или знак упоминания внутри бейджа.
}

impl TextRole {
    /// Возвращает размер, высоту строки, насыщенность и цвет для этой роли.
    pub(super) fn style(self, palette: Palette) -> (Pixels, Pixels, FontWeight, Hsla) {
        let (size, height, weight, color) = match self {
            TextRole::Heading => (16., 22., FontWeight::SEMIBOLD, palette.text),
            TextRole::ProfileHeading => (20., 24., FontWeight::MEDIUM, palette.text),
            TextRole::Label => (14., 20., FontWeight::MEDIUM, palette.text),
            TextRole::Body => (14., 20., FontWeight::NORMAL, palette.text),
            TextRole::Caption => (12., 18., FontWeight::NORMAL, palette.text_secondary),
            TextRole::Initials => (12., 16., FontWeight::SEMIBOLD, palette.text),
            TextRole::Badge => (11., 11., FontWeight::MEDIUM, palette.badge_text),
        };
        (px(size), px(height), weight, color)
    }
}

/// Рисует текст системным шрифтом GPUI в заданной роли.
pub fn label(palette: Palette, role: TextRole, text: impl Into<SharedString>) -> Div {
    text_role(palette, role).child(text.into())
}

/// Измеряет подпись тем же шрифтом, которым её рисует шапка.
pub(in crate::gpui_client) fn label_width(
    palette: Palette,
    role: TextRole,
    text: &SharedString,
    window: &Window,
) -> Pixels {
    let (size, _, weight, _) = role.style(palette);
    let mut style = window.text_style();
    style.font_weight = weight;
    let run = style.to_run(text.len());
    window
        .text_system()
        .shape_line(text.clone(), size, &[run], None)
        .width
        .ceil()
}

/// Задаёт общую роль текста для надписей и выделяемого тела сообщения.
pub(in crate::gpui_client) fn text_role(palette: Palette, role: TextRole) -> Div {
    let (size, height, weight, color) = role.style(palette);
    div()
        .text_size(size)
        .line_height(height)
        .font_weight(weight)
        .text_color(color)
}

/// Рисует одну строку уже после того, как GPUI выделил ширину под текст.
pub(in crate::gpui_client) fn ellipsized_label(
    palette: Palette,
    role: TextRole,
    text: impl Into<SharedString>,
) -> Div {
    let (_, height, _, _) = role.style(palette);
    ellipsized_text(text_role(palette, role), text, height, None, None)
}

/// Сокращает оформленную строку по её фактической ширине.
/// Если передано окно, строка сама сообщает свою естественную ширину родителю.
pub(in crate::gpui_client) fn ellipsized_text(
    base: Div,
    text: impl Into<SharedString>,
    height: Pixels,
    trailing: Option<(usize, HighlightStyle)>,
    compact: Option<&Window>,
) -> Div {
    let mut text = text.into();
    if text.contains(['\n', '\r']) {
        text = text.replace(['\n', '\r'], " ").into();
    }
    single_line_text(base, text, height, trailing, compact, false)
}

/// Показывает одну строку многострочного текста с многоточием для скрытого продолжения.
pub(in crate::gpui_client) fn first_line_label(
    palette: Palette,
    role: TextRole,
    text: &str,
) -> Div {
    let (_, height, _, _) = role.style(palette);
    let (line, more) = first_text_line(text);
    single_line_text(
        text_role(palette, role),
        SharedString::new(line),
        height,
        None,
        None,
        more,
    )
}

/// Рисует однострочный текст после получения фактических границ GPUI.
fn single_line_text(
    mut base: Div,
    text: SharedString,
    height: Pixels,
    trailing: Option<(usize, HighlightStyle)>,
    compact: Option<&Window>,
    more: bool,
) -> Div {
    let refinement = base.text_style().clone();
    let shape = move |window: &Window, text: SharedString, prefix: usize| {
        let mut style = window.text_style();
        if let Some(refinement) = &refinement {
            style.refine(refinement);
        }
        shape_styled_line(window, text, prefix, &style, trailing)
    };
    let base = if let Some(window) = compact {
        let width = shape(window, text.clone(), text.len()).width.ceil();
        base.w(width).min_w_0().max_w_full()
    } else {
        base.w_full()
    };
    base.h(height).overflow_hidden().child(
        canvas(
            move |bounds, window, _| {
                let width = single_line_width(bounds, window.content_mask().bounds);
                fit_line(&text, width, more, |text, prefix| {
                    shape(window, text, prefix)
                })
            },
            move |bounds, line, window, app| {
                if let Some(line) = line {
                    let _ = line.paint(bounds.origin, height, window, app);
                }
            },
        )
        .size_full(),
    )
}

/// Берёт ширину полотна или видимый остаток строки, если вложенный замер дал ноль.
fn single_line_width(bounds: Bounds<Pixels>, clip: Bounds<Pixels>) -> Pixels {
    if bounds.size.width > px(0.) {
        bounds.size.width
    } else {
        // Родитель с overflow_hidden ограничивает полотно фактическими границами строки.
        clip.right() - bounds.left()
    }
}

/// Подбирает первую строку для элемента, которому доступен текст только во время замера.
pub(in crate::gpui_client) fn fit_first_text_line(
    text: &str,
    width: Option<Pixels>,
    style: &TextStyle,
    window: &Window,
) -> Option<ShapedLine> {
    let (line, more) = first_text_line(text);
    let line = SharedString::new(line);
    fit_line(
        &line,
        width.unwrap_or(px(f32::MAX)),
        more,
        |text, prefix| shape_styled_line(window, text, prefix, style, None),
    )
}

/// Читает первую строку и проверяет, осталось ли под ней видимое продолжение.
fn first_text_line(text: &str) -> (&str, bool) {
    text.split_once(['\r', '\n'])
        .map_or((text, false), |(line, rest)| {
            (line.trim_end(), !rest.trim().is_empty())
        })
}

/// Сохраняет начертание и цвет начала и окончания строки при каждом замере.
fn shape_styled_line(
    window: &Window,
    text: SharedString,
    prefix: usize,
    style: &TextStyle,
    trailing: Option<(usize, HighlightStyle)>,
) -> ShapedLine {
    let size = style.font_size.to_pixels(window.rem_size());
    let len = text.len();
    let text_system = window.text_system();
    if let Some((start, highlight)) = trailing.filter(|(start, _)| *start < prefix) {
        let last = style.clone().highlight(highlight).to_run(len - start);
        if start == 0 {
            text_system.shape_line(text, size, &[last], None)
        } else {
            text_system.shape_line(text, size, &[style.to_run(start), last], None)
        }
    } else {
        text_system.shape_line(text, size, &[style.to_run(len)], None)
    }
}

/// Оставляет целые графемы и добавляет многоточие, если полная строка не помещается.
fn fit_line(
    text: &SharedString,
    width: Pixels,
    more: bool,
    shape: impl Fn(SharedString, usize) -> ShapedLine,
) -> Option<ShapedLine> {
    if (!more && text.is_empty()) || width <= px(0.) {
        return None;
    }
    let original = shape(
        if more {
            format!("{text}…").into()
        } else {
            text.clone()
        },
        text.len(),
    );
    if original.width <= width {
        return Some(original);
    }

    // Встроенное усечение GPUI 0.2.2 может передать Core Text разрезанную UTF-8
    // последовательность. Собираем каждую пробную строку из целых графем.
    let mut best = shape("…".into(), 0);
    if best.width > width {
        return None;
    }
    let boundaries: Vec<_> = text
        .grapheme_indices(true)
        .map(|(start, _)| start)
        .skip(1)
        .collect();
    let (mut from, mut to) = (0, boundaries.len());
    while from < to {
        let middle = from + (to - from) / 2;
        let end = boundaries[middle];
        let suffix = shape(format!("{}…", &text[..end]).into(), end);
        if suffix.width <= width {
            best = suffix;
            from = middle + 1;
        } else {
            to = middle;
        }
    }
    Some(best)
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;

    /// Показывает оформленный заголовок темы и канала в ширине окна.
    struct Heading;

    impl gpui::Render for Heading {
        /// Измеряет подпись после того, как GPUI разложил окно.
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            div().size_full().child(
                ellipsized_text(div(), TITLE, px(20.), trailing(), None)
                    .debug_selector(|| "styled-heading".into()),
            )
        }
    }

    const TOPIC: &str = "Тема e\u{301}👩‍💻";
    const TITLE: &str = "Тема e\u{301}👩‍💻 · Канал проекта";

    /// Использует видимую ширину строки, когда полотно цитаты получило нулевую ширину.
    #[gpui::test]
    fn collapsed_quote_canvas_still_fits_text(cx: &mut gpui::TestAppContext) {
        let (_, ui) = cx.add_window_view(|_, _| Heading);
        let origin = gpui::point(px(382.), px(428.));
        let bounds = |width| Bounds::new(origin, gpui::size(px(width), px(20.)));
        let clip = bounds(266.);
        let text = "Первый источник";

        ui.update(|window, _| {
            let style = window.text_style();
            let fit = |canvas| {
                fit_first_text_line(text, Some(single_line_width(canvas, clip)), &style, window)
            };
            assert_eq!(fit(bounds(0.)).unwrap().text.as_ref(), text);
            assert_eq!(fit(bounds(266.)).unwrap().text.as_ref(), text);
            let offscreen = Bounds::new(clip.top_right(), gpui::size(px(0.), px(20.)));
            assert!(fit(offscreen).is_none());
        });
    }

    /// Задаёт отдельное начертание и цвет для канала после названия темы.
    fn trailing() -> Option<(usize, HighlightStyle)> {
        Some((
            TOPIC.len(),
            HighlightStyle {
                color: Some(rgb(0x677583).into()),
                font_weight: Some(FontWeight::NORMAL),
                ..Default::default()
            },
        ))
    }

    /// Проверяет полную строку, обрезку по графемам и исчезновение текста при нулевой ширине.
    #[gpui::test]
    fn styled_heading_keeps_whole_graphemes_at_final_width(cx: &mut gpui::TestAppContext) {
        let (_, ui) = cx.add_window_view(|_, _| Heading);
        let short = format!("{TOPIC}…");
        let (wide, narrow) = ui.update(|window, _| {
            let style = window.text_style();
            (
                shape_styled_line(window, TITLE.into(), TITLE.len(), &style, trailing()).width
                    + px(2.),
                shape_styled_line(
                    window,
                    short.clone().into(),
                    TOPIC.len(),
                    &style,
                    trailing(),
                )
                .width
                .ceil(),
            )
        });
        let title: SharedString = TITLE.into();

        for (width, expected) in [(wide, TITLE), (narrow, short.as_str()), (wide, TITLE)] {
            ui.simulate_resize(gpui::size(width, px(120.)));
            ui.run_until_parked();
            let bounds = ui
                .debug_bounds("styled-heading")
                .expect("границы заголовка");
            ui.update(|window, _| {
                let style = window.text_style();
                let shape =
                    |text, prefix| shape_styled_line(window, text, prefix, &style, trailing());
                let line =
                    fit_line(&title, bounds.size.width, false, shape).expect("видимая строка");
                assert_eq!(line.text.as_ref(), expected);
                assert!(line.width <= bounds.size.width);
                assert!(fit_line(&title, px(0.), false, shape).is_none());
            });
        }
    }

    /// Показывает длинный текст тем же однострочным элементом, что и компактная цитата.
    struct CompactQuote {
        text: String, // Первая строка длиннее прежнего лимита, затем идёт отдельный абзац.
    }

    impl gpui::Render for CompactQuote {
        /// Оставляет элементу всю текущую ширину области для текста.
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let palette = Palette::for_mode(ThemeMode::Light);
            div().size_full().child(
                first_line_label(palette, TextRole::Body, &self.text)
                    .debug_selector(|| "compact-quote-line".into()),
            )
        }
    }

    /// На широком окне помещается вся первая строка, на узком обрезка измеряется заново.
    #[gpui::test]
    fn compact_quote_fills_the_first_line_at_each_window_width(cx: &mut gpui::TestAppContext) {
        let first = "i".repeat(92);
        let text = format!("{first}\r\nСкрытое продолжение");
        let (_, ui) = cx.add_window_view(|_, _| CompactQuote { text: text.clone() });
        let style = ui.update(|window, _| {
            let mut style = window.text_style();
            let mut role = text_role(Palette::for_mode(ThemeMode::Light), TextRole::Body);
            style.refine(role.text_style().as_ref().unwrap());
            style
        });
        let wide = ui.update(|window, _| {
            fit_first_text_line(&text, None, &style, window)
                .unwrap()
                .width
                .ceil()
                + px(2.)
        });
        let narrow = wide / 2.;
        for width in [wide, narrow, wide] {
            ui.simulate_resize(gpui::size(width, px(120.)));
            ui.run_until_parked();
            let bounds = ui.debug_bounds("compact-quote-line").unwrap();
            assert_eq!(bounds.size.height, px(20.));
            ui.update(|window, _| {
                let line =
                    fit_first_text_line(&text, Some(bounds.size.width), &style, window).unwrap();
                assert!(line.width <= bounds.size.width);
                assert!(line.text.ends_with('…'));
                let prefix = line.text.trim_end_matches('…');
                assert!(first.starts_with(prefix));
                if width == wide {
                    assert_eq!(prefix, first);
                    let single =
                        fit_first_text_line(&first, Some(bounds.size.width), &style, window)
                            .unwrap();
                    assert_eq!(single.text.as_ref(), first);
                } else {
                    assert!(prefix.len() < first.len());
                }
            });
        }
    }
}
