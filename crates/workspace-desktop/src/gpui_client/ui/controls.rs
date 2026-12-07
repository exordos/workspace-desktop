//! Кнопка, индикатор переключателя и оболочка поля с общими состояниями оформления.

use gpui::{
    Animation, AnyElement, App, Bounds, ClickEvent, Div, ElementId, FocusHandle, Hsla, IntoElement,
    PathBuilder, Pixels, SharedString, Stateful, Window, canvas, div, fill, point, prelude::*, px,
    rgb, size as gpui_size,
};
use std::time::Duration;

use super::{
    Icon, IconWeight, Palette, TextRole,
    animation::Motion,
    icons::BUTTON_ICON_SIZE,
    label,
    theme::{COMPACT_CONTROL_INSET, COMPACT_CONTROL_SIZE, CONTROL_BORDER, CONTROL_RADIUS},
};

/// Вид кнопки в зависимости от её роли в интерфейсе.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ButtonAppearance {
    #[default]
    Neutral, // Обычное действие на карточке.
    Primary, // Основное действие, например отправка.
    Ghost,   // Действие без подложки в обычном состоянии.
}

/// Кнопка с подписью и необязательной иконкой. Доступность решает экран.
pub struct Button {
    pub id: ElementId,       // Устойчивый идентификатор для событий и фокуса GPUI.
    pub label: SharedString, // Текст на кнопке. Пустой текст оставляет только иконку.
    pub appearance: ButtonAppearance, // Роль кнопки в интерфейсе.
    pub icon: Option<Icon>,  // Декоративная иконка перед текстом.
    icon_weight: IconWeight, // Толщина обводки встроенной контурной иконки.
    pub disabled: bool,      // Недоступная кнопка пропускает указатель и клавиатуру.
    pub progress: Option<ButtonProgress>, // Ход операции заменяет иконку или добавляется перед текстом.
    progress_animations_enabled: bool,    // Настройка движения для неопределённого прогресса.
    custom_icon: Option<AnyElement>, // Пользовательская иконка, которую загрузка может заменить.
    custom_icon_size: Pixels,        // Размер пользовательского слота, включая кольцо загрузки.
    progress_selector: Option<SharedString>, // Метка для UI-проверок конкретного сценария.
}

/// Состояние операции, которую показывает кнопка.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ButtonProgress {
    Determinate { min: f64, max: f64, value: f64 }, // Текущее значение в заданном диапазоне.
    Indeterminate, // Ход неизвестен; при включённых анимациях дуга вращается.
}

/// Приводит значение к доле 0..1; некорректный диапазон становится неопределённым.
pub(super) fn progress_fraction(min: f64, max: f64, value: f64) -> Option<f32> {
    if !min.is_finite() || !max.is_finite() || !value.is_finite() || max <= min {
        return None;
    }
    if value <= min {
        return Some(0.0);
    }
    if value >= max {
        return Some(1.0);
    }
    // Масштабирование до вычитания не даёт переполнить разность крайних f64.
    let scale = min.abs().max(max.abs());
    let min = min / scale;
    let max = max / scale;
    let value = value / scale;
    Some(((value - min) / (max - min)).clamp(0.0, 1.0) as f32)
}

/// Форматирует ограниченную долю для подписи в центре кольца.
fn progress_percent(fraction: f32) -> String {
    format!("{}%", (fraction.clamp(0.0, 1.0) * 100.0).round() as u8)
}

/// Даёт крупному кольцу толстую линию, сохраняя тонкую обводку в кнопочном слоте.
fn progress_ring_stroke(size: Pixels) -> Pixels {
    if size >= px(35.) { px(3.5) } else { px(2.5) }
}

/// Округляет только открытые концы дуги: ноль остаётся пустым, полный круг — ровным.
fn progress_has_rounded_caps(progress: Option<f32>) -> bool {
    progress.map_or(true, |progress| progress > 0. && progress < 1.)
}

/// Сохраняет контраст кольца, даже если само действие недоступно.
pub(super) fn progress_indicator_color(
    palette: Palette,
    appearance: ButtonAppearance,
    disabled: bool,
) -> Hsla {
    if appearance == ButtonAppearance::Primary && !disabled {
        palette.on_accent
    } else {
        palette.accent
    }
}

/// Рисует круговой ход загрузки; `None` показывает дугу без числа.
pub fn download_progress_ring(
    progress: Option<f32>,
    size: Pixels,
    color: Hsla,
    track: Hsla,
) -> impl IntoElement {
    download_progress_ring_at(progress, size, color, track, 0.)
}

/// Рисует кольцо с угловым сдвигом, чтобы общий цикл мог вращать неизвестный ход.
fn download_progress_ring_at(
    progress: Option<f32>,
    size: Pixels,
    color: Hsla,
    track: Hsla,
    offset: f32,
) -> impl IntoElement {
    let progress = progress.map(|value| value.clamp(0.0, 1.0));
    let stroke = progress_ring_stroke(size);
    div()
        .relative()
        .size(size)
        .flex_none()
        .child(
            div()
                .size_full()
                .rounded_full()
                .border(stroke)
                .border_color(track),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let center = point(
                        bounds.origin.x + bounds.size.width / 2.,
                        bounds.origin.y + bounds.size.height / 2.,
                    );
                    let radius = bounds.size.width.min(bounds.size.height) / 2. - stroke / 2.;
                    let (start, end) = match progress {
                        Some(progress) => (
                            -std::f32::consts::FRAC_PI_2 + offset,
                            -std::f32::consts::FRAC_PI_2
                                + offset
                                + std::f32::consts::TAU * progress,
                        ),
                        None => (
                            -std::f32::consts::FRAC_PI_2 + offset,
                            -std::f32::consts::FRAC_PI_2 + offset + std::f32::consts::PI * 0.55,
                        ),
                    };
                    if (end - start).abs() < 0.001 {
                        return;
                    }
                    let steps = (((end - start).abs() * 12.).ceil() as usize).max(2);
                    let mut path = PathBuilder::stroke(stroke);
                    for step in 0..=steps {
                        let angle = start + (end - start) * step as f32 / steps as f32;
                        let point = point(
                            center.x + radius * angle.cos(),
                            center.y + radius * angle.sin(),
                        );
                        if step == 0 {
                            path.move_to(point);
                        } else {
                            path.line_to(point);
                        }
                    }
                    if progress == Some(1.0) {
                        // Замыкаем полный круг, чтобы на стыке не осталось плоских торцов.
                        path.close();
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                    if progress_has_rounded_caps(progress) {
                        // Круги радиусом в половину толщины продолжают линию без сужения.
                        let cap_radius = stroke / 2.;
                        for angle in [start, end] {
                            let cap_center = point(
                                center.x + radius * angle.cos(),
                                center.y + radius * angle.sin(),
                            );
                            let cap_bounds = Bounds::new(
                                point(cap_center.x - cap_radius, cap_center.y - cap_radius),
                                gpui_size(stroke, stroke),
                            );
                            window.paint_quad(fill(cap_bounds, color).corner_radii(cap_radius));
                        }
                    }
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
}

impl Button {
    /// Готовит обычную текстовую кнопку с указанным идентификатором.
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: text.into(),
            appearance: ButtonAppearance::Neutral,
            icon: None,
            icon_weight: IconWeight::Regular,
            disabled: false,
            progress: None,
            progress_animations_enabled: true,
            custom_icon: None,
            custom_icon_size: BUTTON_ICON_SIZE,
            progress_selector: None,
        }
    }

    /// Задаёт толщину встроенной контурной иконки, сохраняя цвет для состояний кнопки.
    pub fn with_icon_weight(mut self, weight: IconWeight) -> Self {
        self.icon_weight = weight;
        self
    }

    /// Показывает ход операции; передайте настройку анимаций аккаунта.
    pub fn with_progress(mut self, progress: ButtonProgress, animations_enabled: bool) -> Self {
        self.progress = Some(progress);
        self.progress_animations_enabled = animations_enabled;
        self
    }

    /// Вставляет готовую иконку; лоадер займёт её слот, пока задан прогресс.
    pub fn with_custom_icon(mut self, icon: impl IntoElement, size: Pixels) -> Self {
        self.custom_icon = Some(icon.into_any_element());
        self.custom_icon_size = size;
        self
    }

    /// Задаёт устойчивую метку индикатора для UI-проверок.
    pub fn with_progress_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.progress_selector = Some(selector.into());
        self
    }

    /// Рисует кнопку и вызывает действие при клике, Enter или пробеле.
    pub fn render(
        self,
        palette: Palette,
        focus: Option<&FocusHandle>,
        on_activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        self.render_event(palette, focus, move |_, window, app| {
            on_activate(window, app)
        })
    }

    /// Рисует кнопку с указанным размером иконки, сохраняя обычное поведение.
    pub(in crate::gpui_client) fn render_with_icon_size(
        self,
        palette: Palette,
        focus: Option<&FocusHandle>,
        icon_size: Pixels,
        on_activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        self.render_event_with_cancel(
            palette,
            focus,
            icon_size,
            move |_, window, app| on_activate(window, app),
            None,
        )
    }

    /// Передаёт источнику клавиатурный или мышиный клик, если для фокуса они различаются.
    pub(in crate::gpui_client) fn render_event(
        self,
        palette: Palette,
        focus: Option<&FocusHandle>,
        on_activate: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        self.render_event_with_cancel(palette, focus, BUTTON_ICON_SIZE, on_activate, None)
    }

    /// При активной операции вызывает отмену вместо повторного запуска.
    pub fn render_cancellable(
        self,
        palette: Palette,
        focus: Option<&FocusHandle>,
        on_activate: impl Fn(&mut Window, &mut App) + 'static,
        on_cancel: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        self.render_event_with_cancel(
            palette,
            focus,
            BUTTON_ICON_SIZE,
            move |_, window, app| on_activate(window, app),
            Some(Box::new(move |_, window, app| on_cancel(window, app))),
        )
    }

    /// Рисует кнопку нужного размера и передаёт клик в активацию или отмену загрузки.
    fn render_event_with_cancel(
        mut self,
        palette: Palette,
        focus: Option<&FocusHandle>,
        icon_size: Pixels,
        on_activate: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        on_cancel: Option<Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>>,
    ) -> Stateful<Div> {
        let background = match self.appearance {
            ButtonAppearance::Neutral => palette.card,
            ButtonAppearance::Primary => palette.accent,
            ButtonAppearance::Ghost => gpui::transparent_black(),
        };
        let foreground = match (self.disabled, self.appearance) {
            (true, _) => palette.text_muted,
            (false, ButtonAppearance::Primary) => palette.on_accent,
            (false, _) => palette.text,
        };
        let icon_color = if self.disabled {
            palette.disabled
        } else {
            foreground
        };
        let progress_color = progress_indicator_color(palette, self.appearance, self.disabled);
        let (hover, pressed) = match self.appearance {
            ButtonAppearance::Primary => (palette.accent.opacity(0.9), palette.accent.opacity(0.8)),
            ButtonAppearance::Neutral | ButtonAppearance::Ghost => {
                (palette.card_hover, palette.card_hover.opacity(0.78))
            }
        };
        let progress_size = self.custom_icon_size;
        let progress_animations_enabled = self.progress_animations_enabled;
        let progress_animation_id = ElementId::from((self.id.clone(), "progress"));
        let indicator = self.progress.map(|progress| {
            let selector = self
                .progress_selector
                .clone()
                .unwrap_or_else(|| "button-progress-ring".into());
            // Невалидный диапазон ведёт себя как неизвестный: число скрыто, дуга движется.
            let progress = match progress {
                ButtonProgress::Determinate { min, max, value }
                    if progress_fraction(min, max, value).is_none() =>
                {
                    ButtonProgress::Indeterminate
                }
                progress => progress,
            };
            let ring = match progress {
                ButtonProgress::Determinate { min, max, value } => {
                    let fraction = progress_fraction(min, max, value);
                    let ring_size = progress_size.max(px(26.));
                    div()
                        .relative()
                        .size(ring_size)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(download_progress_ring(
                            fraction,
                            ring_size,
                            progress_color,
                            palette.border,
                        ))
                        .when_some(fraction, |ring, fraction| {
                            let selector = format!("{}-percent", selector);
                            ring.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(8.))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(progress_color)
                                            .child(progress_percent(fraction))
                                            .debug_selector(move || selector.clone()),
                                    ),
                            )
                        })
                        .debug_selector(move || selector.to_string())
                        .into_any_element()
                }
                ButtonProgress::Indeterminate => {
                    let selector = selector.clone();
                    Motion::from_preference(progress_animations_enabled).animate(
                        div().size(progress_size),
                        progress_animation_id,
                        0.,
                        || Animation::new(Duration::from_millis(900)).repeat(),
                        move |_, progress| {
                            let selector = selector.clone();
                            div()
                                .size(progress_size)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(download_progress_ring_at(
                                    None,
                                    progress_size,
                                    progress_color,
                                    palette.border,
                                    std::f32::consts::TAU * progress,
                                ))
                                .debug_selector(move || selector.to_string())
                        },
                    )
                }
            };
            ring
        });
        let button = div()
            .id(self.id)
            .h(COMPACT_CONTROL_SIZE)
            .min_w(COMPACT_CONTROL_SIZE)
            .px(COMPACT_CONTROL_INSET)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .rounded(CONTROL_RADIUS)
            .border(CONTROL_BORDER)
            .border_color(gpui::transparent_black())
            .bg(
                if self.disabled && self.appearance == ButtonAppearance::Primary {
                    palette.card
                } else {
                    background
                },
            )
            .when_some(indicator, |button, indicator| button.child(indicator))
            .when(self.progress.is_none(), |button| {
                button.children(self.custom_icon.take()).children(
                    self.icon.map(|icon| {
                        icon.element_with_weight(icon_size, icon_color, self.icon_weight)
                    }),
                )
            })
            .when(!self.label.is_empty(), |button| {
                button.child(
                    label(palette, TextRole::Label, self.label)
                        .text_color(foreground)
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden(),
                )
            });
        if self.disabled {
            button
        } else {
            let loading = self.progress.is_some();
            activate_click(
                button
                    .hover(|style| style.bg(hover))
                    .active(|style| style.bg(pressed)),
                focus,
                palette,
                move |event, window, app| {
                    if loading {
                        if let Some(on_cancel) = &on_cancel {
                            on_cancel(event, window, app);
                        }
                    } else {
                        on_activate(event, window, app);
                    }
                },
            )
        }
    }
}

#[cfg(test)]
mod progress_tests {
    use super::{
        progress_fraction, progress_has_rounded_caps, progress_percent, progress_ring_stroke,
    };
    use gpui::px;

    #[test]
    fn progress_range_is_normalized_and_clamped() {
        assert_eq!(progress_fraction(0.0, 100.0, 0.0), Some(0.0));
        assert_eq!(progress_fraction(0.0, 100.0, 42.0), Some(0.42));
        assert_eq!(progress_fraction(0.0, 100.0, 100.0), Some(1.0));
        assert_eq!(progress_fraction(10.0, 30.0, 20.0), Some(0.5));
        assert_eq!(progress_fraction(10.0, 30.0, -5.0), Some(0.0));
        assert_eq!(progress_fraction(10.0, 30.0, 45.0), Some(1.0));
        assert_eq!(progress_fraction(-1.0e308, 1.0e308, 0.0), Some(0.5));
        assert_eq!(progress_fraction(0.0, 100.0, -1.0e300), Some(0.0));
        assert_eq!(progress_fraction(0.0, 100.0, 1.0e300), Some(1.0));
        assert_eq!(progress_fraction(-f64::MAX, f64::MAX, 0.0), Some(0.5));
        assert_eq!(
            progress_fraction(-f64::MAX, f64::MAX, f64::MAX / 2.0),
            Some(0.75)
        );
        assert_eq!(progress_fraction(0.0, f64::MAX, f64::MAX / 2.0), Some(0.5));
    }

    #[test]
    fn invalid_progress_ranges_have_no_percentage() {
        for (min, max, value) in [
            (1.0, 1.0, 1.0),
            (2.0, 1.0, 1.5),
            (f64::NAN, 1.0, 0.5),
            (0.0, f64::NAN, 0.5),
            (0.0, 1.0, f64::NAN),
            (f64::INFINITY, 2.0, 1.5),
            (0.0, f64::NEG_INFINITY, 0.5),
            (0.0, 1.0, f64::INFINITY),
            (0.0, f64::INFINITY, 0.5),
            (0.0, 1.0, f64::NEG_INFINITY),
        ] {
            assert_eq!(progress_fraction(min, max, value), None);
        }
    }

    #[test]
    fn progress_percentage_stays_within_zero_and_one_hundred() {
        for fraction in [-f32::MAX, -1.0, 0.0, 0.999, 1.0, 2.0, f32::MAX] {
            let percent = progress_percent(fraction);
            let value = percent
                .strip_suffix('%')
                .expect("процент заканчивается знаком %")
                .parse::<u8>()
                .expect("процент остаётся целым числом");
            assert!(value <= 100, "значение {percent} вышло за предел 100%");
        }
        assert_eq!(progress_percent(-f32::MAX), "0%");
        assert_eq!(progress_percent(f32::MAX), "100%");
    }

    #[test]
    fn progress_percentage_is_readable_at_each_boundary() {
        assert_eq!(progress_percent(0.0), "0%");
        assert_eq!(progress_percent(0.42), "42%");
        assert_eq!(progress_percent(1.0), "100%");
    }

    #[test]
    fn progress_ring_stroke_grows_for_large_indicators() {
        assert_eq!(progress_ring_stroke(px(26.)), px(2.5));
        assert_eq!(progress_ring_stroke(px(35.)), px(3.5));
    }

    #[test]
    fn only_open_progress_arcs_have_rounded_caps() {
        assert!(progress_has_rounded_caps(None));
        assert!(!progress_has_rounded_caps(Some(0.0)));
        assert!(progress_has_rounded_caps(Some(0.001)));
        assert!(progress_has_rounded_caps(Some(0.5)));
        assert!(!progress_has_rounded_caps(Some(1.0)));
    }
}

/// Собирает базовую строку сайдбара с иконкой, текстом и местом для дополнения справа.
pub(in crate::gpui_client) fn sidebar_item(
    icon: impl IntoElement,
    text: Div,
    icon_gap: gpui::Pixels,
) -> Div {
    div()
        .relative()
        .w_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap(icon_gap)
                .child(div().flex_none().child(icon))
                .child(text.min_w_0()),
        )
}

/// Подключает одинаковые события мыши и клавиатуры у кнопок и строк.
pub(in crate::gpui_client) fn activate(
    element: Stateful<Div>,
    focus: Option<&FocusHandle>,
    palette: Palette,
    on_activate: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    activate_click(element, focus, palette, move |_, window, app| {
        on_activate(window, app)
    })
}

/// Сохраняет тип клика у тех элементов, которые управляют переходом фокуса.
pub(in crate::gpui_client) fn activate_click(
    element: Stateful<Div>,
    focus: Option<&FocusHandle>,
    palette: Palette,
    on_activate: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    // GPUI преобразует Enter и пробел у сфокусированного элемента в событие клика.
    element
        .map(|element| match focus {
            Some(focus) => element.track_focus(&focus.clone().tab_stop(true)),
            None => element.focusable(),
        })
        .tab_stop(true)
        .when(palette.keyboard_focus_visible(), |element| {
            element.focus(|style| style.border_color(palette.focus))
        })
        .cursor_pointer()
        .on_click(on_activate)
}

/// Не считает длинное движение мыши обычным нажатием.
pub(in crate::gpui_client) fn click_is_stationary(event: &ClickEvent) -> bool {
    let ClickEvent::Mouse(event) = event else {
        return true;
    };
    let dx = (event.up.position.x - event.down.position.x).abs();
    let dy = (event.up.position.y - event.down.position.y).abs();
    dx <= px(2.) && dy <= px(2.)
}

/// Рисует переключатель 36 × 20 px. Нажатиями и фокусом владеет вызывающая строка.
pub(in crate::gpui_client) fn switch_indicator(palette: Palette, checked: bool) -> Div {
    div()
        .w(px(36.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .flex_none()
        .flex()
        .justify_between()
        .bg(if checked {
            palette.accent
        } else {
            palette.border
        })
        .when(checked, |element| element.child(div()))
        .child(div().size(px(16.)).rounded_full().bg(rgb(0xffffff)))
}

/// Визуальное состояние оболочки поля.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FieldAppearance {
    #[default]
    Normal, // Обычное поле.
    Focused,  // Вложенный редактор готов принимать ввод.
    Invalid,  // Экран передал ошибку ввода.
    Disabled, // Экран заблокировал изменение значения.
}

/// Рисует оболочку вокруг элемента ввода. Текстом и фокусом владеет экран.
pub fn field(palette: Palette, appearance: FieldAppearance, control: impl IntoElement) -> Div {
    let border = match appearance {
        FieldAppearance::Focused if palette.keyboard_focus_visible() => palette.focus,
        FieldAppearance::Normal | FieldAppearance::Disabled | FieldAppearance::Focused => {
            palette.border
        }
        FieldAppearance::Invalid => palette.danger,
    };
    div()
        .min_w_0()
        .min_h(COMPACT_CONTROL_SIZE)
        .px(COMPACT_CONTROL_INSET)
        .flex()
        .items_center()
        .rounded(CONTROL_RADIUS)
        .border(CONTROL_BORDER)
        .border_color(border)
        .bg(palette.field)
        .text_color(match appearance {
            FieldAppearance::Disabled => palette.text_muted,
            _ => palette.text,
        })
        .overflow_hidden()
        .child(control)
}

/// Закрывает четыре внешних угла цветом окружающей поверхности.
pub(in crate::gpui_client) fn rounded_surface_corners(
    radius: Pixels,
    surface: Hsla,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            // GPUI ограничивает переполнение прямоугольником, поэтому закрываем углы отдельно.
            let control = radius * 0.447_715_25;
            let mut shape = PathBuilder::fill();
            for (corner, dx, dy) in [
                (bounds.origin, 1., 1.),
                (bounds.top_right(), -1., 1.),
                (bounds.bottom_left(), 1., -1.),
                (bounds.bottom_right(), -1., -1.),
            ] {
                let at = |x: Pixels, y: Pixels| point(corner.x + x * dx, corner.y + y * dy);
                shape.move_to(corner);
                shape.line_to(at(radius, px(0.)));
                shape.cubic_bezier_to(at(px(0.), radius), at(control, px(0.)), at(px(0.), control));
                shape.close();
            }
            if let Ok(path) = shape.build() {
                window.paint_path(path, surface);
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}
