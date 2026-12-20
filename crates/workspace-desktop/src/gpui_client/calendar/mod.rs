//! Показывает готовое расписание и передаёт действия пользователя вызывающему экрану.
//! Здесь описаны входные данные, состояния загрузки, навигация по датам и карточка события.

use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration as StdDuration};

use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime};
use gpui::{
    Context, Div, Entity, EventEmitter, ScrollHandle, Subscription, Task, Transformation, Window,
    div, point, prelude::*, px, radians, relative,
};
use uuid::Uuid;

mod create;
pub(super) use create::CalendarCreateError;
pub use create::CalendarCreateIntent;
use create::CreateEventForm;

mod caldav;
use caldav::CaldavPanel;
pub(super) use caldav::{
    CalendarCaldavConnection, CalendarCaldavCredentials, CalendarCaldavError, CalendarCaldavIntent,
    CalendarCaldavState, CalendarCaldavStatus,
};

/// Число соседних недель, которые календарь держит вокруг выбранной.
pub(super) const WEEK_BUFFER_WEEKS: i32 = 2;

use crate::gpui_client::{
    Language,
    ui::{
        Button, DatePicker, DatePickerChanged, FilterGroup, Icon, Palette, PickerOptions, TextRole,
        checkbox::Checkbox, filter_button, label,
    },
};

/// Выбирает разметку расписания.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CalendarMode {
    Day, // Один день с повесткой.
    #[default]
    Week, // Семь колонок с событиями.
    Month, // Месячная сетка.
}

/// Календарь, который можно показать или скрыть в расписании.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarSource {
    pub id: Uuid,      // Устойчивый UUID календаря из Core.
    pub name: String,  // Имя календаря для пользователя.
    pub color: u32,    // Цвет метки в RGB.
    pub visible: bool, // Участвует ли календарь в расписании.
}

/// Событие календаря с локальным временем для показа в выбранной зоне.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarEvent {
    pub id: Uuid,                    // Устойчивый UUID события.
    pub calendar_id: Uuid,           // UUID календаря-владельца.
    pub title: String,               // Заголовок события.
    pub starts_at: NaiveDateTime,    // Локальное начало события.
    pub ends_at: NaiveDateTime,      // Локальный конец события.
    pub description: Option<String>, // Подробности или None.
    pub location: Option<String>,    // Место или None.
}

/// Сообщает, загружается ли расписание, загружено ли оно или завершилось ошибкой.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    Loading,       // Запрос ещё выполняется.
    Ready,         // Список получен, в том числе если он пуст.
    Error(String), // Текст ошибки для показа.
}

/// Данные и выборы, которые экран получает от владельца календаря.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarState {
    pub language: Language,             // Язык аккаунта для всех подписей экрана.
    pub today: NaiveDate,               // Сегодня, переданный снаружи для проверяемого результата.
    pub now: NaiveDateTime,             // Текущий локальный момент для отметки на временной шкале.
    pub current_date: NaiveDate,        // Дата, на которую указывает расписание.
    pub mode: CalendarMode,             // Выбранный вид расписания.
    pub calendars: Vec<CalendarSource>, // Календари и их видимость.
    pub events: Vec<CalendarEvent>, // События видимого периода и недельного окна соседних недель.
    pub load: LoadState,            // Состояние чтения расписания.
    pub selected_event: Option<Uuid>, // UUID открытой карточки или None.
    pub details: Option<CalendarEvent>, // Данные карточки, загруженные отдельно по UUID.
    pub details_load: LoadState,    // Состояние чтения выбранной карточки.
}

/// Действие, которое экран должен обработать и при необходимости передать в Core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalendarIntent {
    SetDate(NaiveDate),    // Показать выбранный день.
    SetMode(CalendarMode), // Переключить вид.
    SetCalendarVisibility {
        id: Uuid,
        visible: bool,
    }, // Показать или скрыть календарь.
    OpenEvent(Uuid),       // Открыть карточку события.
    CloseDetails,          // Закрыть карточку события.
    RetrySchedule {
        start: NaiveDate,
        end_exclusive: NaiveDate,
    }, // Повторить загрузку периода.
    Create(CalendarCreateIntent), // Создать событие или проверить отправленный запрос.
    RetryDetails(Uuid),    // Повторить загрузку карточки.
}

/// Начало и конец видимого периода; конец не входит в диапазон.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleRange {
    pub start: NaiveDate,         // Первый день периода.
    pub end_exclusive: NaiveDate, // Первый день после периода.
}

/// Позиционирует событие по минутам дня и свободной полосе среди пересечений.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TimedPlacement {
    event: CalendarEvent, // Событие, которое нужно отрисовать.
    start_minute: u32,    // Начало в минутах от местной полуночи, с обрезкой на сутки.
    end_minute: u32,      // Конец в минутах от местной полуночи, с обрезкой на сутки.
    lane: usize,          // Полоса среди событий, которые пересекаются по времени.
    lane_count: usize,    // Число полос в группе пересечений.
}

/// Раскладывает события по соседним полосам, когда их интервалы пересекаются.
fn place_timed_events(events: Vec<CalendarEvent>, day: NaiveDate) -> Vec<TimedPlacement> {
    let start_of_day = day.and_hms_opt(0, 0, 0).expect("полночь входит в сутки");
    let end_of_day = start_of_day + Duration::days(1);
    let mut sorted: Vec<_> = events
        .into_iter()
        .filter_map(|event| {
            let start = event.starts_at.max(start_of_day);
            let end = event.ends_at.min(end_of_day);
            (start < end).then_some((event, start, end))
        })
        .collect();
    sorted.sort_by_key(|(_, start, end)| (*start, *end));
    let mut placements = Vec::new();
    let mut group_start = 0;
    while group_start < sorted.len() {
        let mut group_end = sorted[group_start].2;
        let mut group_limit = group_start + 1;
        while group_limit < sorted.len() && sorted[group_limit].1 < group_end {
            group_end = group_end.max(sorted[group_limit].2);
            group_limit += 1;
        }
        let mut lane_ends: Vec<NaiveDateTime> = Vec::new();
        for (event, start, end) in &sorted[group_start..group_limit] {
            let lane = lane_ends
                .iter()
                .position(|lane_end| *lane_end <= *start)
                .unwrap_or(lane_ends.len());
            if lane == lane_ends.len() {
                lane_ends.push(*end);
            } else {
                lane_ends[lane] = *end;
            }
            placements.push(TimedPlacement {
                event: event.clone(),
                start_minute: start.signed_duration_since(start_of_day).num_minutes() as u32,
                end_minute: end.signed_duration_since(start_of_day).num_minutes() as u32,
                lane,
                lane_count: 0,
            });
        }
        let lane_count = lane_ends.len().max(1);
        for placement in placements.iter_mut().rev().take(group_limit - group_start) {
            placement.lane_count = lane_count;
        }
        group_start = group_limit;
    }
    placements
}

/// Считает границы дня, недели или календарного месяца.
pub fn visible_range(date: NaiveDate, mode: CalendarMode) -> VisibleRange {
    let start = match mode {
        CalendarMode::Day => date,
        CalendarMode::Week => {
            date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
        }
        CalendarMode::Month => {
            let first = date.with_day(1).unwrap_or(date);
            first - Duration::days(i64::from(first.weekday().num_days_from_monday()))
        }
    };
    let end_exclusive = match mode {
        CalendarMode::Day => start + Duration::days(1),
        CalendarMode::Week => start + Duration::days(7),
        CalendarMode::Month => start + Duration::days(42),
    };
    VisibleRange {
        start,
        end_exclusive,
    }
}

/// Перемещает выбранную дату ровно на один период текущего вида.
pub fn step_date(date: NaiveDate, mode: CalendarMode, direction: i32) -> NaiveDate {
    match mode {
        CalendarMode::Day => date + Duration::days(i64::from(direction)),
        CalendarMode::Week => date + Duration::days(i64::from(direction) * 7),
        CalendarMode::Month => {
            if direction < 0 {
                date.checked_sub_months(Months::new(direction.unsigned_abs()))
                    .unwrap_or(date)
            } else {
                date.checked_add_months(Months::new(direction.unsigned_abs()))
                    .unwrap_or(date)
            }
        }
    }
}

/// Добавляет плитке события общий hover, указатель и контур выбора без смены её размера.
fn event_tile_interaction(
    tile: gpui::Stateful<Div>,
    color: gpui::Hsla,
    palette: Palette,
    selected: bool,
) -> gpui::Stateful<Div> {
    tile.border_1()
        .border_color(if selected {
            palette.accent_soft
        } else {
            gpui::transparent_black()
        })
        .cursor_pointer()
        .hover(move |tile| tile.bg(color.blend(palette.card_hover.opacity(0.18))))
}

/// Экран календаря для автономного использования и последующего подключения к Runtime.
pub struct CalendarView {
    state: CalendarState, // Последний снимок, переданный владельцем данных.
    schedule_refresh_error: Option<String>, // Ошибка сверки при доступном расписании.
    date_picker: Entity<DatePicker>, // Общий UI-кит выбора дня.
    create: CreateEventForm, // Состояние диалога разового события.
    create_focus: gpui::FocusHandle, // Кнопка открытия и возврат фокуса.
    create_region_end: gpui::FocusHandle, // Конец диалога для обратного обхода по Tab.
    create_region: gpui::FocusHandle, // Область клавиатурных действий диалога.
    create_cancel_focus: gpui::FocusHandle, // Кнопка закрытия формы.
    create_submit_focus: gpui::FocusHandle, // Кнопка сохранения формы.
    caldav: CaldavPanel,  // Форма подключения и безопасный снимок статусов.
    mode_filters: FilterGroup, // Общий ряд кнопок вида с клавиатурным фокусом.
    week_scroll: ScrollHandle, // Единая вертикальная прокрутка всех часовых шкал.
    week_horizontal_scroll: ScrollHandle, // Совмещает заголовки и тело всех недель окна.
    week_day_width: Rc<Cell<f32>>, // Ширина дня зависит от окна, но не бывает меньше 120 px.
    week_initial_positioned: Rc<Cell<bool>>, // True после первого перехода к рабочему времени.
    week_scroll_revision: Rc<Cell<u64>>, // Отсекает задержанный итог прокрутки после другой команды.
    week_settle_task: Option<Task<()>>,  // Единственный отложенный итог жеста.
    _date_subscription: Subscription,    // Переводит выбор пикера в намерение экрана.
}

impl EventEmitter<CalendarIntent> for CalendarView {}
impl EventEmitter<CalendarCaldavIntent> for CalendarView {}

impl CalendarView {
    /// Создаёт экран со снимком данных и отправляет выбранную дату наружу.
    pub fn new(state: CalendarState, cx: &mut Context<Self>) -> Self {
        let date_picker = cx.new(|cx| {
            DatePicker::new(
                Some(state.current_date),
                state.today,
                PickerOptions {
                    language: state.language,
                    ..Default::default()
                },
                cx,
            )
            .calendar_sidebar()
            .highlight_week(state.mode == CalendarMode::Week)
        });
        let date_subscription =
            cx.subscribe(&date_picker, |view, _, change: &DatePickerChanged, cx| {
                view.week_scroll_revision
                    .set(view.week_scroll_revision.get().wrapping_add(1));
                view.week_settle_task.take();
                let week_width = view.week_day_width.get() * 7.;
                view.week_horizontal_scroll
                    .set_offset(point(px(-week_width * WEEK_BUFFER_WEEKS as f32), px(0.)));
                view.state.current_date = change.0;
                cx.emit(CalendarIntent::SetDate(change.0));
            });
        let week_scroll = ScrollHandle::new();
        week_scroll.set_offset(point(px(0.), px(-9. * 68.)));
        let week_horizontal_scroll = ScrollHandle::new();
        week_horizontal_scroll.set_offset(point(px(-840. * WEEK_BUFFER_WEEKS as f32), px(0.)));
        Self {
            caldav: CaldavPanel::new(state.language, cx),
            create: CreateEventForm::default(),
            create_focus: cx.focus_handle().tab_stop(true),
            create_region: cx.focus_handle(),
            create_region_end: cx.focus_handle(),
            create_cancel_focus: cx.focus_handle().tab_stop(true),
            create_submit_focus: cx.focus_handle().tab_stop(true),
            state,
            schedule_refresh_error: None,
            date_picker,
            mode_filters: FilterGroup::new(3, cx),
            week_scroll,
            week_horizontal_scroll,
            week_day_width: Rc::new(Cell::new(120.)),
            week_initial_positioned: Rc::new(Cell::new(false)),
            week_scroll_revision: Rc::new(Cell::new(0)),
            week_settle_task: None,
            _date_subscription: date_subscription,
        }
    }

    /// Заменяет снимок после ответа владельца данных и синхронизирует дату пикера.
    pub fn set_state(&mut self, state: CalendarState, cx: &mut Context<Self>) {
        let date = state.current_date;
        let highlight_week = state.mode == CalendarMode::Week;
        let navigation_changed = date != self.state.current_date || state.mode != self.state.mode;
        self.caldav.set_language(state.language, cx);
        self.state = state;
        if navigation_changed {
            self.week_scroll_revision
                .set(self.week_scroll_revision.get().wrapping_add(1));
            self.week_settle_task.take();
            let week_width = self.week_day_width.get() * 7.;
            self.week_horizontal_scroll
                .set_offset(point(px(-week_width * WEEK_BUFFER_WEEKS as f32), px(0.)));
        }
        self.date_picker.update(cx, |picker, cx| {
            picker.set_value(Some(date), cx);
            picker.set_highlight_week(highlight_week, cx);
        });
        cx.notify();
    }

    /// Обновляет список и ход подключения отдельно от расписания.
    pub(super) fn set_caldav_state(&mut self, state: CalendarCaldavState, cx: &mut Context<Self>) {
        self.caldav.set_state(state, cx);
    }

    /// Показывает ошибку фонового запроса отдельно от доступного расписания.
    pub(super) fn set_schedule_refresh_error(&mut self, error: Option<String>) {
        self.schedule_refresh_error = error;
    }

    /// Очищает форму и статусы при уходе из календаря или смене входа.
    pub(super) fn reset_caldav(&mut self, cx: &mut Context<Self>) {
        self.caldav.reset(cx);
    }

    /// Возвращает текущий снимок, чтобы галерея или владелец могли его прочитать.
    pub fn state(&self) -> &CalendarState {
        &self.state
    }

    /// Отправляет намерение и сразу обновляет локальный выбор для отзывчивого интерфейса.
    fn emit(&mut self, intent: CalendarIntent, cx: &mut Context<Self>) {
        match intent {
            CalendarIntent::SetDate(date) => {
                self.state.current_date = date;
                self.week_scroll_revision
                    .set(self.week_scroll_revision.get().wrapping_add(1));
                self.week_settle_task.take();
                let week_width = self.week_day_width.get() * 7.;
                self.week_horizontal_scroll
                    .set_offset(point(px(-week_width * WEEK_BUFFER_WEEKS as f32), px(0.)));
                self.date_picker
                    .update(cx, |picker, cx| picker.set_value(Some(date), cx));
            }
            CalendarIntent::SetMode(mode) => {
                if self.state.mode != mode {
                    self.week_scroll_revision
                        .set(self.week_scroll_revision.get().wrapping_add(1));
                    self.week_settle_task.take();
                    let week_width = self.week_day_width.get() * 7.;
                    self.week_horizontal_scroll
                        .set_offset(point(px(-week_width * WEEK_BUFFER_WEEKS as f32), px(0.)));
                }
                self.state.mode = mode;
            }
            CalendarIntent::SetCalendarVisibility { id, visible } => {
                if let Some(calendar) = self
                    .state
                    .calendars
                    .iter_mut()
                    .find(|calendar| calendar.id == id)
                {
                    calendar.visible = visible;
                }
            }
            CalendarIntent::OpenEvent(id) => {
                self.state.selected_event = Some(id);
                self.state.details = None;
                self.state.details_load = LoadState::Loading;
            }
            CalendarIntent::CloseDetails => {
                self.state.selected_event = None;
                self.state.details = None;
            }
            CalendarIntent::RetrySchedule { .. } => {
                if self.state.load != LoadState::Ready {
                    self.state.load = LoadState::Loading;
                }
                self.schedule_refresh_error = None;
            }
            CalendarIntent::Create(_) => {}
            CalendarIntent::RetryDetails(_) => self.state.details_load = LoadState::Loading,
        }
        cx.emit(intent);
        cx.notify();
    }

    /// После инерционной прокрутки выбирает неделю по центру и возвращает её в средний слот.
    fn settle_week_scroll(&mut self, cx: &mut Context<Self>) {
        let viewport_width = f32::from(self.week_horizontal_scroll.bounds().size.width);
        if viewport_width <= 0. {
            return;
        }
        let offset = self.week_horizontal_scroll.offset();
        let week_width = self.week_day_width.get() * 7.;
        let content_left = -f32::from(offset.x);
        let visible_center = (viewport_width + 70.) / 2.;
        let index = (((content_left + visible_center - 70.) / week_width - 0.5).round() as i32)
            .clamp(0, 2 * WEEK_BUFFER_WEEKS);
        let displacement = index - WEEK_BUFFER_WEEKS;
        let visible_week_width = (viewport_width - 70.).max(0.);
        let max_week_offset = (week_width - visible_week_width).max(0.);
        let remainder = (content_left - index as f32 * week_width).clamp(0., max_week_offset);
        if displacement != 0 {
            let date = step_date(self.state.current_date, CalendarMode::Week, displacement);
            self.emit(CalendarIntent::SetDate(date), cx);
        }
        self.week_horizontal_scroll.set_offset(point(
            px(-(WEEK_BUFFER_WEEKS as f32 * week_width + remainder)),
            offset.y,
        ));
        cx.notify();
    }

    /// Делает кнопку действия с переводом, фокусом и типизированным намерением.
    fn action_button(
        &self,
        id: &'static str,
        text: &'static str,
        intent: CalendarIntent,
        palette: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let entity = cx.entity();
        let selector = id.to_owned();
        Button::new(id, self.state.language.tr(text))
            .render(palette, None, move |_, app| {
                entity.update(app, |view, cx| view.emit(intent.clone(), cx));
            })
            .debug_selector(move || selector.clone())
    }

    /// Рисует квадратную стрелку навигации и передаёт выбор периода экрану.
    fn arrow_button(
        &self,
        id: &'static str,
        direction: i32,
        palette: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let entity = cx.entity();
        let icon = Icon::CalendarNext.element(px(20.), palette.text);
        let icon = if direction < 0 {
            icon.with_transformation(Transformation::rotate(radians(std::f32::consts::PI)))
        } else {
            icon
        };
        Button::new(id, "")
            .with_custom_icon(icon, px(20.))
            .render(palette, None, move |_, app| {
                entity.update(app, |view, cx| {
                    view.emit(
                        CalendarIntent::SetDate(step_date(
                            view.state.current_date,
                            view.state.mode,
                            direction,
                        )),
                        cx,
                    );
                });
            })
            .debug_selector(move || id.into())
            .w(px(52.))
            .h(px(40.))
    }

    /// Форматирует дату с днями недели и месяцами из локали календаря.
    fn localized_day(&self, date: NaiveDate, include_year: bool) -> String {
        let weekday_key = match date.weekday() {
            chrono::Weekday::Mon => "datePicker.mon",
            chrono::Weekday::Tue => "datePicker.tue",
            chrono::Weekday::Wed => "datePicker.wed",
            chrono::Weekday::Thu => "datePicker.thu",
            chrono::Weekday::Fri => "datePicker.fri",
            chrono::Weekday::Sat => "datePicker.sat",
            chrono::Weekday::Sun => "datePicker.sun",
        };
        let weekday = self.state.language.tr(weekday_key);
        if include_year {
            let calendar_date = crate::platform::message_time::CalendarDate {
                year: date.year() as u16,
                month: date.month() as u8,
                day: date.day() as u8,
            };
            format!(
                "{weekday}, {}",
                crate::gpui_client::ui::calendar_date_label(calendar_date, self.state.language)
            )
        } else {
            format!("{weekday} {:02}", date.day())
        }
    }

    /// Показывает выбор вида расписания общим компонентом UI-кита.
    fn render_modes(&self, window: &Window, cx: &Context<Self>) -> Div {
        let labels = ["calendar.day", "calendar.week", "calendar.month"];
        let modes = [CalendarMode::Day, CalendarMode::Week, CalendarMode::Month];
        let entity = cx.entity();
        let buttons = labels
            .into_iter()
            .zip(modes)
            .enumerate()
            .map(|(index, (key, mode))| {
                let entity = entity.clone();
                filter_button(
                    gpui::ElementId::named_usize("calendar-mode", index),
                    self.state.language.tr(key),
                    self.state.mode == mode,
                    Palette::for_window(window, cx),
                    Some(self.mode_filters.focus(index)),
                    move |_, app| {
                        entity.update(app, |view, cx| view.emit(CalendarIntent::SetMode(mode), cx));
                    },
                )
                .h(px(40.))
                .debug_selector(move || format!("calendar-mode-{index}"))
            });
        self.mode_filters
            .render(Palette::for_window(window, cx), window, buttons)
    }

    /// Строит навигацию по датам и компактную полосу переключения вида.
    fn render_toolbar(&self, window: &Window, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let palette = Palette::for_window(window, cx);
        div()
            .id("calendar-toolbar")
            .debug_selector(|| "calendar-toolbar".into())
            .w_full()
            .h(px(84.))
            .pt(px(24.))
            .px(px(18.))
            .pr(px(20.))
            .child(
                div()
                    .h(px(40.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .gap(px(1.))
                            .rounded(px(8.))
                            .child(self.arrow_button("calendar-prev", -1, palette, cx))
                            .child(self.arrow_button("calendar-next", 1, palette, cx)),
                    )
                    .child(self.action_button(
                        "calendar-today",
                        "calendar.today",
                        CalendarIntent::SetDate(self.state.today),
                        palette,
                        cx,
                    ))
                    .child(self.render_modes(window, cx))
                    .child({
                        let mut button =
                            Button::new("calendar-more", self.state.language.tr("calendar.more"))
                                .with_custom_icon(
                                    Icon::ChevronDown.element(px(16.), palette.text),
                                    px(16.),
                                );
                        button.disabled = true;
                        button
                            .render(palette, None, |_, _| {})
                            .w(px(113.))
                            .h(px(40.))
                    }),
            )
    }

    /// Показывает календари чекбоксами и встроенный выбор даты.
    fn render_sidebar(
        &self,
        window: &Window,
        width: gpui::Pixels,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = Palette::for_window(window, cx);
        let entity = cx.entity();
        div()
            .id("calendar-calendar-sidebar")
            .debug_selector(|| "calendar-calendar-sidebar".into())
            .w(width)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(20.))
            .px(px(8.))
            .pt(px(20.))
            .pb(px(20.))
            .mt(px(4.))
            .rounded(px(8.))
            .bg(palette.surface)
            .child(self.create_entry(palette, cx))
            .child(self.caldav.entry(self.state.language, palette, cx))
            .when(self.caldav.is_open(), |sidebar| {
                sidebar.child(self.caldav.render(self.state.language, palette, cx))
            })
            .when(!self.caldav.is_open(), |sidebar| {
                sidebar.child(div().w_full().child(self.date_picker.clone()))
            })
            .child(div().mt(px(4.)).flex().flex_col().gap(px(8.)).child(label(
                palette,
                TextRole::Heading,
                self.state.language.tr("calendar.calendars"),
            )))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .children(self.state.calendars.iter().cloned().map(move |calendar| {
                        let entity = entity.clone();
                        let id = calendar.id;
                        let next_visible = !calendar.visible;
                        div()
                            .id(gpui::ElementId::Uuid(id))
                            .debug_selector(move || format!("calendar-row-{id}"))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .h(px(42.))
                            .px(px(12.))
                            .border_b_1()
                            .border_color(palette.border)
                            .cursor_pointer()
                            .hover(|row| row.bg(palette.card_hover))
                            .child(Checkbox::square_colored(
                                gpui::ElementId::named_usize(
                                    "calendar-check",
                                    id.as_u128() as usize,
                                ),
                                calendar.visible,
                                gpui::rgb(calendar.color).into(),
                                crate::gpui_client::ui::animation::Motion::from_preference(false),
                            ))
                            .child(label(palette, TextRole::Body, calendar.name))
                            .on_click(move |_, _, app| {
                                entity.update(app, |view, cx| {
                                    view.emit(
                                        CalendarIntent::SetCalendarVisibility {
                                            id,
                                            visible: next_visible,
                                        },
                                        cx,
                                    )
                                });
                            })
                    })),
            )
            .overflow_y_scroll()
    }

    /// Показывает список событий выбранного дня и выделяет пустое, загружаемое и ошибочное состояния.
    fn render_agenda(&self, window: &Window, cx: &Context<Self>) -> Div {
        let palette = Palette::for_window(window, cx);
        let date = self.state.current_date;
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .px(px(20.))
            .gap(px(16.))
            .child(div().h(px(18.)).child(label(
                palette,
                TextRole::Caption,
                self.state.language.tr("calendar.events"),
            )))
            .child(
                div()
                    .h(px(40.))
                    .w(px(300.))
                    .flex()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(palette.card_selected)
                            .child(label(
                                palette,
                                TextRole::Body,
                                self.state.language.tr("calendar.upcoming"),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(palette.card)
                            .child(
                                label(
                                    palette,
                                    TextRole::Body,
                                    self.state.language.tr("calendar.past"),
                                )
                                .text_color(palette.text_muted),
                            ),
                    ),
            )
            .child(self.render_events_list(window, cx, date, date + Duration::days(1)))
    }

    /// Рисует общий список событий и все состояния ответа для повестки и боковой панели.
    fn render_events_list(
        &self,
        window: &Window,
        cx: &Context<Self>,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Div {
        let palette = Palette::for_window(window, cx);
        let events = self.visible_events(start, end);
        match &self.state.load {
            LoadState::Loading => div().child(label(
                palette,
                TextRole::Caption,
                self.state.language.tr("calendar.loading"),
            )),
            LoadState::Error(message) => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label(palette, TextRole::Body, message.clone()))
                .child(self.retry_button(window, cx)),
            LoadState::Ready if events.is_empty() => div().child(label(
                palette,
                TextRole::Caption,
                self.state.language.tr("calendar.empty"),
            )),
            LoadState::Ready => div().flex().flex_col().gap(px(8.)).children(
                events
                    .into_iter()
                    .map(|event| self.event_tile(event, palette, cx)),
            ),
        }
    }

    /// Показывает события выбранного дня или периода в боковой панели.
    fn render_period_events(
        &self,
        window: &Window,
        width: gpui::Pixels,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = Palette::for_window(window, cx);
        let range = visible_range(self.state.current_date, self.state.mode);
        let mut grouped: BTreeMap<NaiveDate, Vec<CalendarEvent>> = BTreeMap::new();
        for event in self.visible_events(range.start, range.end_exclusive) {
            grouped
                .entry(event.starts_at.date())
                .or_default()
                .push(event);
        }
        let status = match &self.state.load {
            LoadState::Loading => Some(div().child(label(
                palette,
                TextRole::Caption,
                self.state.language.tr("calendar.loading"),
            ))),
            LoadState::Error(message) => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(label(palette, TextRole::Body, message.clone()))
                    .child(self.retry_button(window, cx)),
            ),
            LoadState::Ready if grouped.is_empty() => Some(div().child(label(
                palette,
                TextRole::Caption,
                self.state.language.tr("calendar.empty"),
            ))),
            LoadState::Ready => None,
        };
        div()
            .id("calendar-period-events")
            .debug_selector(|| "calendar-period-events".into())
            .w(width)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(20.))
            .px(px(8.))
            .pt(px(20.))
            .pb(px(20.))
            .mt(px(4.))
            .rounded(px(8.))
            .bg(palette.surface)
            .overflow_y_scroll()
            .child(
                div()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(8.))
                    .child(label(
                        palette,
                        TextRole::Body,
                        self.state.language.tr("calendar.events"),
                    ))
                    .child(label(palette, TextRole::Caption, "×")),
            )
            .child(
                div()
                    .h(px(40.))
                    .w_full()
                    .flex()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(palette.card_selected)
                            .child(label(
                                palette,
                                TextRole::Body,
                                self.state.language.tr("calendar.upcoming"),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(palette.card)
                            .child(
                                label(
                                    palette,
                                    TextRole::Body,
                                    self.state.language.tr("calendar.past"),
                                )
                                .text_color(palette.text_muted),
                            ),
                    ),
            )
            .children(status)
            .children(grouped.into_iter().map(|(day, mut events)| {
                events.sort_by_key(|event| event.starts_at);
                let count = events.len();
                let title = if day == self.state.today {
                    format!("{} ({count})", self.state.language.tr("calendar.today"))
                } else if day == self.state.today + Duration::days(1) {
                    format!("{} ({count})", self.state.language.tr("calendar.tomorrow"))
                } else {
                    format!("{} ({count})", self.localized_day(day, false))
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        label(palette, TextRole::Caption, title).text_color(palette.text_secondary),
                    )
                    .children(
                        events
                            .into_iter()
                            .map(|event| self.event_tile(event, palette, cx)),
                    )
            }))
    }

    /// Показывает недельную или месячную сетку, включая события, пересекающие день.
    fn render_grid(&self, window: &Window, cx: &Context<Self>) -> Div {
        if self.state.mode == CalendarMode::Week {
            return self.render_week_grid(window, cx);
        }
        let palette = Palette::for_window(window, cx);
        let range = visible_range(self.state.current_date, self.state.mode);
        let first = self
            .state
            .current_date
            .with_day(1)
            .expect("первое число месяца");
        let next_month = first.checked_add_months(Months::new(1)).unwrap_or(first);
        let last = next_month.pred_opt().unwrap_or(first);
        let weeks =
            ((i64::from(first.weekday().num_days_from_monday()) + i64::from(last.day()) + 6) / 7)
                .max(5);
        let count = (weeks * 7) as usize;
        let days: Vec<_> = (0..count)
            .map(|offset| range.start + Duration::days(offset as i64))
            .collect();
        let entity = cx.entity();
        let mut cells: Vec<_> = days
            .into_iter()
            .map(|day| {
                let current_month = day.month() == self.state.current_date.month()
                    && day.year() == self.state.current_date.year();
                let mut cell = div()
                    .id(gpui::ElementId::named_usize(
                        "calendar-day",
                        day.num_days_from_ce() as usize,
                    ))
                    .debug_selector(move || format!("calendar-day-{}", day.num_days_from_ce()))
                    .min_w_0()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(7.))
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .bg(if day == self.state.current_date {
                        palette.surface
                    } else {
                        palette.background.blend(palette.surface.opacity(0.5))
                    })
                    .child(
                        label(
                            palette,
                            TextRole::Body,
                            if current_month {
                                day.format("%-d").to_string()
                            } else {
                                format!("{}", day.format("%-d"))
                            },
                        )
                        .text_color(if day == self.state.current_date {
                            palette.accent
                        } else if current_month {
                            palette.text
                        } else {
                            palette.text_muted
                        }),
                    );
                let mut events = self.visible_events(day, day + Duration::days(1));
                events.sort_by_key(|event| event.starts_at);
                for event in events.into_iter().take(4) {
                    let id = event.id;
                    let open = entity.clone();
                    let selected = self.state.selected_event == Some(id);
                    let color = self.event_color(event.calendar_id, palette);
                    cell = cell.child(
                        event_tile_interaction(
                            div()
                                .id(gpui::ElementId::Uuid(id))
                                .debug_selector(move || format!("calendar-month-event-{id}"))
                                .h(px(27.))
                                .min_w_0()
                                .flex()
                                .items_center()
                                .px(px(6.))
                                .rounded(px(5.))
                                .bg(color),
                            color,
                            palette,
                            selected,
                        )
                        .child(
                            label(
                                palette,
                                TextRole::Caption,
                                format!("{}  {}", event.starts_at.format("%-H:%M"), event.title),
                            )
                            .debug_selector(move || format!("calendar-month-event-label-{id}"))
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_color(gpui::rgb(0xe4e0ff)),
                        )
                        .on_click(move |_, _, app| {
                            open.update(app, |view, cx| {
                                view.emit(CalendarIntent::OpenEvent(id), cx)
                            })
                        }),
                    );
                }
                cell
            })
            .collect();
        let headings = [
            "datePicker.mon",
            "datePicker.tue",
            "datePicker.wed",
            "datePicker.thu",
            "datePicker.fri",
            "datePicker.sat",
            "datePicker.sun",
        ];
        let heading = div()
            .h(px(31.))
            .flex()
            .gap(px(4.))
            .children(headings.into_iter().map(|key| {
                div().flex_1().flex().items_center().pl(px(8.)).child(
                    label(palette, TextRole::Body, self.state.language.tr(key))
                        .text_color(palette.text),
                )
            }));
        let mut rows = Vec::new();
        for week in 0..weeks as usize {
            let week_cells: Vec<_> = cells.drain(..7).collect();
            rows.push(
                div()
                    .id(gpui::ElementId::named_usize("calendar-month-week", week))
                    .debug_selector(move || format!("calendar-month-week-{week}"))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(4.))
                    .children(week_cells),
            );
        }
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(heading)
            .children(rows)
    }

    /// Раскладывает события по общим временным шкалам скользящего окна недель.
    fn render_week_grid(&self, window: &Window, cx: &Context<Self>) -> Div {
        let palette = Palette::for_window(window, cx);
        let range = visible_range(self.state.current_date, CalendarMode::Week);
        let days: Vec<_> = (0..(2 * WEEK_BUFFER_WEEKS * 7 + 7))
            .map(|offset| range.start + Duration::days(i64::from(offset - WEEK_BUFFER_WEEKS * 7)))
            .collect();
        let day_width = self.week_day_width.get();
        let horizontal_offset = self.week_horizontal_scroll.offset().x;
        let pinned_gutter_left = px(-f32::from(horizontal_offset));
        let headers = div()
            .relative()
            .h(px(36.))
            .flex()
            .items_center()
            .child(div().w(px(70.)).flex_shrink_0())
            .child(
                div()
                    .absolute()
                    .left(pinned_gutter_left)
                    .top_0()
                    .w(px(70.))
                    .h_full()
                    .bg(palette.background)
                    .block_mouse_except_scroll(),
            )
            .children(days.iter().copied().map(|day| {
                div()
                    .id(gpui::ElementId::named_usize(
                        "calendar-week-heading",
                        day.num_days_from_ce() as usize,
                    ))
                    .w(px(day_width))
                    .flex_shrink_0()
                    .min_w(px(120.))
                    .flex()
                    .items_center()
                    .pl(px(8.))
                    .border_l_1()
                    .border_color(if day == self.state.today {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .child(
                        label(
                            palette,
                            TextRole::Heading,
                            format!(
                                "{} {}",
                                day.day(),
                                self.localized_day(day, false)
                                    .split_whitespace()
                                    .next()
                                    .unwrap_or("")
                            ),
                        )
                        .text_color(if day == self.state.today {
                            palette.accent
                        } else {
                            palette.text
                        }),
                    )
            }));
        let columns = days.into_iter().enumerate().map(|(column_index, day)| {
            let placements =
                place_timed_events(self.visible_events(day, day + Duration::days(1)), day);
            let guides = (0..24).map(|hour| {
                let top = px(hour as f32 * 68.);
                div()
                    .absolute()
                    .top(top)
                    .left_0()
                    .right_0()
                    .h(px(68.))
                    .border_t_1()
                    .border_color(palette.border)
            });
            let tiles = placements.into_iter().map(|placement| {
                let event_id = placement.event.id;
                let duration = placement
                    .end_minute
                    .saturating_sub(placement.start_minute)
                    .max(30);
                let top = px(placement.start_minute as f32 * 68. / 60.);
                let height = px((duration as f32 * 68. / 60.).max(28.));
                let lane_width = 1. / placement.lane_count as f32;
                let left = relative(placement.lane as f32 * lane_width);
                let right = relative(1. - (placement.lane + 1) as f32 * lane_width);
                div()
                    .debug_selector(move || format!("calendar-week-event-{event_id}"))
                    .absolute()
                    .top(top)
                    .left(left)
                    .right(right)
                    .h(height)
                    .px(px(3.))
                    .child(self.event_tile(placement.event, palette, cx).h_full())
            });
            div()
                .id(gpui::ElementId::named_usize(
                    "calendar-week-day",
                    day.num_days_from_ce() as usize,
                ))
                .debug_selector(move || format!("calendar-week-day-{column_index}"))
                .w(px(day_width))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(if day == self.state.today {
                    palette.accent
                } else {
                    palette.border
                })
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(24. * 68.))
                        .min_h(px(24. * 68.))
                        .overflow_hidden()
                        .children(guides)
                        .children(tiles),
                )
        });
        let hours = div()
            .absolute()
            .left(pinned_gutter_left)
            .top_0()
            .w(px(70.))
            .flex_shrink_0()
            .h(px(24. * 68.))
            .bg(palette.background)
            .block_mouse_except_scroll()
            .children((0..24).map(|hour| {
                div()
                    .absolute()
                    .top(px(hour as f32 * 68.))
                    .left_0()
                    .right_0()
                    .h(px(68.))
                    .flex()
                    .items_start()
                    .pt(px(12.))
                    .child(
                        label(palette, TextRole::Caption, format!("{hour}:00"))
                            .debug_selector(move || format!("calendar-week-hour-{hour}"))
                            .text_color(palette.text_muted),
                    )
            }));
        let positioned = Rc::clone(&self.week_initial_positioned);
        let vertical_scroll = self.week_scroll.clone();
        let horizontal_revision = Rc::clone(&self.week_scroll_revision);
        let horizontal_scroll = self.week_horizontal_scroll.clone();
        let resize_scroll = horizontal_scroll.clone();
        let day_width_cell = Rc::clone(&self.week_day_width);
        let mut week_horizontal_viewport = div()
            .id("calendar-week-body-viewport")
            .debug_selector(|| "calendar-week-body-viewport".into())
            .flex_1()
            .min_h_0()
            .overflow_x_hidden()
            .track_scroll(&horizontal_scroll);
        week_horizontal_viewport.style().restrict_scroll_to_axis = Some(true);
        let mut week_vertical_viewport = div()
            .on_children_prepainted(move |_, window, _| {
                if !positioned.replace(true) {
                    vertical_scroll.set_offset(point(px(0.), px(-9. * 68.)));
                }
                let viewport_width = f32::from(resize_scroll.bounds().size.width);
                if viewport_width > 0. {
                    let measured_day_width = ((viewport_width - 70.) / 7.).max(120.);
                    let previous_day_width = day_width_cell.get();
                    if (measured_day_width - previous_day_width).abs() > 0.5 {
                        let previous_week_width = previous_day_width * 7.;
                        let next_week_width = measured_day_width * 7.;
                        let offset = resize_scroll.offset();
                        let content_left = -f32::from(offset.x);
                        let local_position =
                            (content_left - 2. * previous_week_width) / previous_week_width;
                        day_width_cell.set(measured_day_width);
                        resize_scroll.set_offset(point(
                            px(-(2. * next_week_width + local_position * next_week_width)),
                            offset.y,
                        ));
                        window.refresh();
                    }
                }
            })
            .id("calendar-week-viewport")
            .debug_selector(|| "calendar-week-viewport".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.week_scroll)
            .child(
                div()
                    .id("calendar-week-grid")
                    .debug_selector(|| "calendar-week-grid".into())
                    .min_w(px(70. + 35. * day_width))
                    .h(px(24. * 68.))
                    .relative()
                    .flex()
                    .flex_row()
                    .child(div().w(px(70.)).flex_shrink_0())
                    .children(columns)
                    .child(hours),
            );
        week_vertical_viewport.style().restrict_scroll_to_axis = Some(true);
        week_horizontal_viewport = week_horizontal_viewport.child(
            div()
                .min_w(px(70. + 35. * day_width))
                .h_full()
                .flex()
                .flex_col()
                .child(headers)
                .child(week_vertical_viewport),
        );
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_0()
            .child(week_horizontal_viewport.on_scroll_wheel(cx.listener(
                move |view, event: &gpui::ScrollWheelEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    if delta.x == px(0.) || delta.x.abs() <= delta.y.abs() {
                        return;
                    }
                    // Не даём внешнему компактному контейнеру применить X как вертикальный wheel.
                    cx.stop_propagation();
                    // Сначала проверяем ось: GPUI иначе может применить диагональный X и Y сразу.
                    let offset = view.week_horizontal_scroll.offset();
                    let max = view.week_horizontal_scroll.max_offset().width;
                    let next_x = (offset.x + delta.x).clamp(-max, px(0.));
                    view.week_horizontal_scroll
                        .set_offset(point(next_x, offset.y));
                    cx.notify();
                    let revision = horizontal_revision.get().wrapping_add(1);
                    horizontal_revision.set(revision);
                    let target = cx.weak_entity();
                    let revision_token = Rc::clone(&horizontal_revision);
                    let timer = cx
                        .background_executor()
                        .timer(StdDuration::from_millis(160));
                    view.week_settle_task = Some(cx.spawn(async move |_, cx| {
                        timer.await;
                        if revision_token.get() == revision {
                            let _ = target.update(cx, Self::settle_week_scroll);
                        }
                    }));
                },
            )))
    }

    /// Оставляет события видимых календарей, которые пересекают выбранный отрезок.
    fn visible_events(&self, start: NaiveDate, end: NaiveDate) -> Vec<CalendarEvent> {
        self.state
            .events
            .iter()
            .filter(|event| {
                self.state
                    .calendars
                    .iter()
                    .any(|calendar| calendar.id == event.calendar_id && calendar.visible)
                    && event.starts_at.date() < end
                    && event.ends_at.date() >= start
            })
            .cloned()
            .collect()
    }

    /// Возвращает заливку встречи из цвета календаря или спокойный цвет темы.
    fn event_color(&self, calendar_id: Uuid, palette: Palette) -> gpui::Hsla {
        self.state
            .calendars
            .iter()
            .find(|calendar| calendar.id == calendar_id)
            .map(|calendar| gpui::rgb(calendar.color).into())
            .unwrap_or(palette.card_selected)
    }

    /// Рисует цветную плитку события и открывает его карточку по нажатию.
    fn event_tile(
        &self,
        event: CalendarEvent,
        palette: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let entity = cx.entity();
        let id = event.id;
        let selected = self.state.selected_event == Some(id);
        let color = self.event_color(event.calendar_id, palette);
        event_tile_interaction(
            div()
                .id(gpui::ElementId::Uuid(id))
                .debug_selector(move || format!("calendar-event-{id}"))
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .px(px(8.))
                .py(px(7.))
                .rounded(px(8.))
                .bg(color),
            color,
            palette,
            selected,
        )
        .child(
            label(palette, TextRole::Body, event.title)
                .debug_selector(move || format!("calendar-event-title-{id}"))
                .w_full()
                .min_w_0()
                .truncate()
                .text_color(gpui::rgb(0xe4e0ff)),
        )
        .child(
            label(
                palette,
                TextRole::Caption,
                format!(
                    "{}–{}",
                    event.starts_at.format("%H:%M"),
                    event.ends_at.format("%H:%M")
                ),
            )
            .debug_selector(move || format!("calendar-event-time-{id}"))
            .w_full()
            .min_w_0()
            .truncate()
            .text_color(gpui::rgb(0xd0d5ed)),
        )
        .on_click(move |_, _, app| {
            entity.update(app, |view, cx| view.emit(CalendarIntent::OpenEvent(id), cx));
        })
    }

    /// Повторяет загрузку текущего периода после ошибки расписания.
    fn retry_button(&self, window: &Window, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let range = visible_range(self.state.current_date, self.state.mode);
        self.action_button(
            "calendar-retry",
            "calendar.retry",
            CalendarIntent::RetrySchedule {
                start: range.start,
                end_exclusive: range.end_exclusive,
            },
            Palette::for_window(window, cx),
            cx,
        )
        .bg(Palette::for_window(window, cx).accent_soft)
    }

    /// Оставляет расписание видимым и предлагает повторить неудачную сверку.
    fn render_schedule_refresh_error(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let message = self.schedule_refresh_error.as_ref()?;
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(8.))
                .px(px(18.))
                .child(label(
                    Palette::for_window(window, cx),
                    TextRole::Body,
                    message.clone(),
                ))
                .child(self.retry_button(window, cx)),
        )
    }

    /// Показывает подробности выбранного события или состояние их загрузки.
    fn render_details(
        &self,
        window: &Window,
        width: gpui::Pixels,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let id = self.state.selected_event?;
        let entity = cx.entity();
        let palette = Palette::for_window(window, cx);
        let event = self.state.details.as_ref().filter(|event| event.id == id);
        let content = match (&self.state.details_load, event) {
            (LoadState::Loading, _) => label(
                palette,
                TextRole::Body,
                self.state.language.tr("calendar.loading"),
            ),
            (LoadState::Error(message), _) => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label(palette, TextRole::Body, message.clone()))
                .child(self.action_button(
                    "calendar-retry-details",
                    "calendar.retry",
                    CalendarIntent::RetryDetails(id),
                    palette,
                    cx,
                )),
            (_, Some(event)) => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label(palette, TextRole::Heading, event.title.clone()))
                .child(label(
                    palette,
                    TextRole::Body,
                    format!(
                        "{}–{}",
                        event.starts_at.format("%d.%m.%Y %H:%M"),
                        event.ends_at.format("%H:%M")
                    ),
                ))
                .children(
                    event
                        .location
                        .clone()
                        .map(|text| label(palette, TextRole::Body, text)),
                )
                .children(
                    event
                        .description
                        .clone()
                        .map(|text| label(palette, TextRole::Body, text)),
                ),
            (_, None) => label(
                palette,
                TextRole::Caption,
                self.state.language.tr("calendar.event_missing"),
            ),
        };
        Some(
            div()
                .w(width)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(16.))
                .px(px(16.))
                .pt(px(20.))
                .pb(px(20.))
                .mt(px(4.))
                .rounded(px(8.))
                .bg(palette.surface)
                .child(
                    div()
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(label(
                            palette,
                            TextRole::Body,
                            self.state.language.tr("calendar.meeting"),
                        ))
                        .child(Button::new("calendar-close-details", "×").render(
                            palette,
                            None,
                            move |_, app| {
                                entity.update(app, |view, cx| {
                                    view.emit(CalendarIntent::CloseDetails, cx)
                                });
                            },
                        )),
                )
                .child(content),
        )
    }
}

impl gpui::Render for CalendarView {
    /// Собирает панель календарей, верхнюю навигацию и повестку либо сетку периода.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_create_focus(window);
        let palette = Palette::for_window(window, cx);
        let narrow = window.bounds().size.width < px(1000.);
        let panel_width =
            px((f32::from(window.bounds().size.width) * 317. / 1920.).clamp(224., 317.));
        let content = if self.state.mode == CalendarMode::Day {
            self.render_agenda(window, cx)
        } else {
            self.render_grid(window, cx)
        };
        let details = self.render_details(window, panel_width, cx);
        let period_events = (self.state.mode != CalendarMode::Day && details.is_none())
            .then(|| self.render_period_events(window, panel_width, cx));
        let refresh_error = self.render_schedule_refresh_error(window, cx);
        let sidebar = self.render_sidebar(window, panel_width, cx);
        let mut panels = div()
            .id("calendar-panels")
            .debug_selector(|| "calendar-panels".into())
            .flex_1()
            .min_h_0()
            .flex()
            .overflow_hidden();
        if narrow {
            let content_height = (f32::from(window.bounds().size.height) * 0.52).clamp(280., 620.);
            panels = panels.flex_col().overflow_y_scroll().child(
                div()
                    .w_full()
                    .h(px(content_height))
                    .flex()
                    .flex_col()
                    .child(self.render_toolbar(window, cx))
                    .children(refresh_error)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .pb(px(20.))
                            .when(self.state.mode == CalendarMode::Month, |panel| {
                                panel.px(px(18.)).pr(px(20.))
                            })
                            .child(content),
                    ),
            );
            if let Some(details) = details {
                panels = panels.child(
                    details
                        .id("calendar-narrow-details")
                        .w_full()
                        .h(px(340.))
                        .mt_0()
                        .overflow_y_scroll(),
                );
            }
            panels = panels.child(sidebar.w_full().h(px(420.)).mt_0());
            if let Some(events) = period_events {
                panels = panels.child(events.w_full().h(px(420.)).mt_0());
            }
        } else {
            panels = panels.child(sidebar).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(self.render_toolbar(window, cx))
                    .children(refresh_error)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .pb(px(20.))
                            .when(self.state.mode == CalendarMode::Month, |panel| {
                                panel.px(px(18.)).pr(px(20.))
                            })
                            .child(content),
                    ),
            );
            if let Some(events) = period_events {
                panels = panels.child(events);
            }
            if let Some(details) = details {
                panels = panels.child(details);
            }
        }
        div()
            .relative()
            .size_full()
            .flex()
            .bg(palette.background)
            .child(panels)
            .children(self.render_create(palette, window, cx))
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

#[cfg(all(test, feature = "gpui-test"))]
mod swipe_tests;
