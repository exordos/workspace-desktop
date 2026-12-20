//! Проверяет границы периодов и намерения, которые создаёт видимое окно календаря.

use chrono::NaiveDate;
use gpui::{Modifiers, TestAppContext, px, size};
use uuid::Uuid;

use super::{
    CalendarEvent, CalendarIntent, CalendarMode, CalendarState, CalendarView, LoadState,
    place_timed_events, step_date, visible_range,
};
use crate::gpui_client::Language;

/// Даёт фиксированный календарный день для проверки переходов.
fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("корректный тестовый день")
}

/// Создаёт готовое пустое состояние, похожее на ответ каталога и списка событий.
fn state(date: NaiveDate) -> CalendarState {
    CalendarState {
        language: Language::Ru,
        today: date,
        now: date.and_hms_opt(12, 0, 0).unwrap(),
        current_date: date,
        mode: CalendarMode::Week,
        calendars: Vec::new(),
        events: Vec::new(),
        load: LoadState::Ready,
        selected_event: None,
        details: None,
        details_load: LoadState::Ready,
    }
}

/// Создаёт событие из фиксированных локальных часов для сеточных проверок.
fn event(id: u128, day: NaiveDate, from: (u32, u32), to: (u32, u32)) -> CalendarEvent {
    let calendar_id = Uuid::from_u128(77);
    CalendarEvent {
        id: Uuid::from_u128(id),
        calendar_id,
        title: format!("Событие {id}"),
        starts_at: day.and_hms_opt(from.0, from.1, 0).unwrap(),
        ends_at: day.and_hms_opt(to.0, to.1, 0).unwrap(),
        description: None,
        location: None,
    }
}

/// Проверяет границы понедельник-воскресенье и шесть недель месячного вида.
#[test]
fn visible_ranges_follow_calendar_grid() {
    let date = day(2024, 3, 6);
    assert_eq!(visible_range(date, CalendarMode::Day).start, date);
    assert_eq!(
        visible_range(date, CalendarMode::Week),
        visible_range(day(2024, 3, 4), CalendarMode::Week)
    );
    let month = visible_range(date, CalendarMode::Month);
    assert_eq!(month.start, day(2024, 2, 26));
    assert_eq!(
        month.end_exclusive - month.start,
        chrono::Duration::days(42)
    );
}

/// Проверяет переходы между видом дня, недели и месяца, включая високосный февраль.
#[test]
fn stepping_preserves_calendar_dates() {
    assert_eq!(
        step_date(day(2024, 2, 29), CalendarMode::Day, 1),
        day(2024, 3, 1)
    );
    assert_eq!(
        step_date(day(2024, 2, 29), CalendarMode::Week, -1),
        day(2024, 2, 22)
    );
    assert_eq!(
        step_date(day(2024, 1, 31), CalendarMode::Month, 1),
        day(2024, 2, 29)
    );
}

/// Проверяет одну плитку на событие, соседние полосы при пересечении и сохранение длины.
#[test]
fn overlapping_events_get_distinct_lanes_and_time_positions() {
    let day = day(2024, 5, 15);
    let placed = place_timed_events(
        vec![
            event(1, day, (9, 0), (10, 0)),
            event(2, day, (9, 30), (11, 0)),
            event(3, day, (12, 0), (13, 30)),
        ],
        day,
    );
    assert_eq!(placed.len(), 3);
    assert_ne!(placed[0].lane, placed[1].lane);
    assert_eq!(placed[0].lane_count, 2);
    assert_eq!(placed[1].lane_count, 2);
    assert_eq!(placed[2].lane, 0);
    assert_eq!(placed[2].lane_count, 1);
    assert_eq!(placed[0].start_minute, 9 * 60);
    assert_eq!(placed[0].end_minute - placed[0].start_minute, 60);
}

/// Проверяет, что кнопка «Сегодня» отправляет намерение с датой, переданной в снимке.
#[gpui::test]
fn today_button_emits_typed_intent(cx: &mut TestAppContext) {
    let today = day(2024, 5, 6);
    let (view, ui) = cx.add_window_view(|_, cx| CalendarView::new(state(today), cx));
    ui.run_until_parked();
    let intents = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = intents.clone();
    ui.update(|_, app| {
        app.subscribe(&view, move |_, intent: &CalendarIntent, _| {
            received.borrow_mut().push(intent.clone())
        })
        .detach();
    });
    let button = ui
        .debug_bounds("calendar-today")
        .expect("видна кнопка перехода к сегодняшнему дню");
    ui.simulate_click(button.center(), Modifiers::none());
    ui.run_until_parked();
    assert_eq!(&*intents.borrow(), &[CalendarIntent::SetDate(today)]);
}

/// Проверяет, что месяц использует нужные пять горизонтальных строк и каждая видна.
#[gpui::test]
fn month_grid_has_six_week_rows(cx: &mut TestAppContext) {
    let date = day(2024, 5, 15);
    let mut snapshot = state(date);
    snapshot.mode = CalendarMode::Month;
    let (_, ui) = cx.add_window_view(|_, cx| CalendarView::new(snapshot, cx));
    ui.simulate_resize(size(px(1500.), px(900.)));
    ui.run_until_parked();
    let rows = [
        "calendar-month-week-0",
        "calendar-month-week-1",
        "calendar-month-week-2",
        "calendar-month-week-3",
        "calendar-month-week-4",
    ];
    for (week, selector) in rows.iter().enumerate() {
        let row = ui.debug_bounds(selector).expect("месячная строка видна");
        assert!(row.size.height > px(0.));
        if week > 0 {
            let previous = ui.debug_bounds(rows[week - 1]).unwrap();
            assert!(
                row.top() >= previous.top(),
                "месячные строки идут по порядку"
            );
        }
    }
}

/// Проверяет широкую и узкую геометрию общей прокрутки недели и плитки встреч.
#[gpui::test]
fn week_grid_keeps_shared_scroll_and_separates_overlaps(cx: &mut TestAppContext) {
    let date = day(2024, 5, 15);
    let calendar_id = Uuid::from_u128(77);
    let mut snapshot = state(date);
    snapshot.calendars.push(super::CalendarSource {
        id: calendar_id,
        name: "Работа".into(),
        color: 0x4f7bd9,
        visible: true,
    });
    snapshot.events = vec![
        event(11, date, (9, 0), (10, 0)),
        event(12, date, (9, 30), (11, 0)),
    ];
    let (view, ui) = cx.add_window_view(|_, cx| CalendarView::new(snapshot, cx));
    ui.simulate_resize(size(px(760.), px(620.)));
    ui.run_until_parked();
    let viewport = ui
        .debug_bounds("calendar-week-body-viewport")
        .expect("общая недельная прокрутка видна");
    assert!(viewport.size.width <= px(760.));
    ui.read(|app| assert!(view.read(app).week_scroll.offset().y <= px(-9. * 68.)));
    assert!(ui.debug_bounds("calendar-week-grid").is_some());
    let first = ui
        .debug_bounds("calendar-week-event-00000000-0000-0000-0000-00000000000b")
        .expect("первая встреча в недельной сетке");
    let second = ui
        .debug_bounds("calendar-week-event-00000000-0000-0000-0000-00000000000c")
        .expect("вторая встреча в недельной сетке");
    assert_ne!(
        first.origin.x, second.origin.x,
        "пересекающиеся события занимают соседние полосы"
    );
    let day_column = ui
        .debug_bounds("calendar-week-day-16")
        .expect("видна колонка среды");
    assert!(
        first.right() <= second.left(),
        "первая встреча не накрывает следующую"
    );
    assert!(
        second.right() <= day_column.right(),
        "плитка не выходит за колонку среды"
    );
    assert_ne!(
        first.origin.y, second.origin.y,
        "разное начало задаёт разную вертикальную позицию"
    );
    assert!(first.size.height > px(0.) && second.size.height > px(0.));
    let title = ui
        .debug_bounds("calendar-event-title-00000000-0000-0000-0000-00000000000b")
        .expect("заголовок встречи имеет видимую область");
    assert!(
        title.size.width > px(0.),
        "область текста занимает доступную ширину плитки"
    );
    ui.simulate_resize(size(px(1500.), px(900.)));
    ui.run_until_parked();
    let wide = ui
        .debug_bounds("calendar-week-body-viewport")
        .expect("широкая недельная сетка видна");
    assert!(
        wide.size.width > viewport.size.width,
        "широкое окно отдаёт больше места недельной сетке"
    );
}

/// Проверяет, что дневная повестка отдаёт заголовку и времени всю ширину плитки.
#[gpui::test]
fn day_agenda_labels_keep_their_tile_width(cx: &mut TestAppContext) {
    let date = day(2024, 5, 15);
    let calendar_id = Uuid::from_u128(77);
    let mut snapshot = state(date);
    snapshot.mode = CalendarMode::Day;
    snapshot.calendars.push(super::CalendarSource {
        id: calendar_id,
        name: "Работа".into(),
        color: 0x3b3466,
        visible: true,
    });
    snapshot.events = vec![
        event(201, date, (9, 0), (10, 0)),
        event(202, date, (11, 0), (12, 0)),
    ];
    let (_, ui) = cx.add_window_view(|_, cx| CalendarView::new(snapshot, cx));
    ui.simulate_resize(size(px(1920.), px(1080.)));
    ui.run_until_parked();

    for (tile_selector, title_selector, time_selector) in [
        (
            "calendar-event-00000000-0000-0000-0000-0000000000c9",
            "calendar-event-title-00000000-0000-0000-0000-0000000000c9",
            "calendar-event-time-00000000-0000-0000-0000-0000000000c9",
        ),
        (
            "calendar-event-00000000-0000-0000-0000-0000000000ca",
            "calendar-event-title-00000000-0000-0000-0000-0000000000ca",
            "calendar-event-time-00000000-0000-0000-0000-0000000000ca",
        ),
    ] {
        let tile = ui
            .debug_bounds(tile_selector)
            .expect("плитка повестки видна");
        let title = ui
            .debug_bounds(title_selector)
            .expect("видна область заголовка");
        let time = ui
            .debug_bounds(time_selector)
            .expect("видна область времени");
        let minimum_width = (tile.size.width - px(18.)).max(px(100.));
        assert!(
            title.size.width >= minimum_width,
            "заголовок сохраняет ширину плитки"
        );
        assert!(
            time.size.width >= minimum_width,
            "время сохраняет ширину плитки"
        );
    }
}

/// Проверяет ширину колонок и положение центральной сетки на двух размерах окна.
#[gpui::test]
fn calendar_columns_follow_reference_and_shrink_at_1280(cx: &mut TestAppContext) {
    let date = day(2024, 5, 15);
    let mut snapshot = state(date);
    snapshot.mode = CalendarMode::Month;
    let (_, ui) = cx.add_window_view(|_, cx| CalendarView::new(snapshot, cx));
    ui.simulate_resize(size(px(1920.), px(959.)));
    ui.run_until_parked();
    let sidebar = ui.debug_bounds("calendar-calendar-sidebar").unwrap();
    let events = ui.debug_bounds("calendar-period-events").unwrap();
    let row = ui.debug_bounds("calendar-month-week-0").unwrap();
    assert_eq!(sidebar.size.width, px(317.));
    assert_eq!(events.origin.x, px(1603.));
    assert_eq!(row.origin.x, px(335.));
    assert_eq!(row.size.width, px(1248.));

    ui.simulate_resize(size(px(1280.), px(700.)));
    ui.run_until_parked();
    let sidebar = ui.debug_bounds("calendar-calendar-sidebar").unwrap();
    let events = ui.debug_bounds("calendar-period-events").unwrap();
    let row = ui.debug_bounds("calendar-month-week-0").unwrap();
    assert_eq!(sidebar.size.width, px(224.));
    assert_eq!(events.origin.x, px(1056.));
    assert_eq!(row.origin.x, px(242.));
    assert_eq!(row.size.width, px(794.));
}

/// Проверяет, что нажатие месячной плитки открывает ту же карточку события.
#[gpui::test]
fn month_event_tile_emits_open_intent(cx: &mut TestAppContext) {
    let date = day(2024, 5, 15);
    let calendar_id = Uuid::from_u128(77);
    let mut snapshot = state(date);
    snapshot.mode = CalendarMode::Month;
    snapshot.calendars.push(super::CalendarSource {
        id: calendar_id,
        name: "Работа".into(),
        color: 0x3b3466,
        visible: true,
    });
    snapshot.events.push(event(101, date, (12, 0), (13, 0)));
    let (view, ui) = cx.add_window_view(|_, cx| CalendarView::new(snapshot, cx));
    ui.simulate_resize(size(px(1280.), px(700.)));
    ui.run_until_parked();
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = events.clone();
    ui.update(|_, app| {
        app.subscribe(&view, move |_, intent: &CalendarIntent, _| {
            received.borrow_mut().push(intent.clone())
        })
        .detach();
    });
    let tile = ui
        .debug_bounds("calendar-month-event-00000000-0000-0000-0000-000000000065")
        .expect("в месячной сетке видна интерактивная плитка");
    ui.simulate_click(tile.center(), Modifiers::none());
    ui.run_until_parked();
    assert_eq!(
        &*events.borrow(),
        &[CalendarIntent::OpenEvent(Uuid::from_u128(101))]
    );
}

/// Уникальный идентификатор доступен тестовым фикстурам календаря.
#[allow(dead_code)]
fn unused_fixture_id() -> Uuid {
    Uuid::nil()
}

mod interaction;

/// После отправки, закрытия формы и сброса входа пароль отсутствует даже в сохранённом экране.
#[gpui::test]
fn caldav_discards_password_after_submit_close_and_reset(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};

    use super::{CalendarCaldavIntent, CalendarCaldavState};

    let (view, ui) = cx.add_window_view(|_, cx| CalendarView::new(state(day(2026, 12, 12)), cx));
    let submitted = Rc::new(Cell::new(0));
    let received = Rc::clone(&submitted);
    ui.update(|_, app| {
        app.subscribe(&view, move |_, intent: &CalendarCaldavIntent, _| {
            if let CalendarCaldavIntent::Create(credentials) = intent {
                assert!(credentials.borrow_mut().take().is_some());
                received.set(received.get() + 1);
            }
        })
        .detach();
    });
    ui.simulate_resize(size(px(1500.), px(900.)));
    ui.run_until_parked();
    let click = |ui: &mut gpui::VisualTestContext, selector| {
        let bounds = ui.debug_bounds(selector).expect(selector);
        ui.simulate_click(bounds.center(), Modifiers::none());
        ui.run_until_parked();
    };
    let enter = |ui: &mut gpui::VisualTestContext, selector, value: &str| {
        click(ui, selector);
        ui.simulate_input(value);
        ui.run_until_parked();
    };
    let password_is_empty =
        |ui: &gpui::VisualTestContext| ui.read(|app| view.read(app).caldav.password_is_empty(app));

    click(ui, "calendar-caldav-open");
    enter(
        ui,
        "calendar-caldav-url",
        "https://calendar.example.test/dav",
    );
    enter(ui, "calendar-caldav-username", "synthetic-login");
    enter(ui, "calendar-caldav-password", "synthetic-password");
    assert!(!password_is_empty(ui));
    click(ui, "calendar-caldav-submit");
    assert_eq!(submitted.get(), 1);
    assert!(password_is_empty(ui));
    click(ui, "calendar-caldav-submit");
    assert_eq!(submitted.get(), 1);

    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.set_caldav_state(CalendarCaldavState::default(), cx);
        });
    });
    ui.run_until_parked();
    enter(ui, "calendar-caldav-password", "synthetic-close");
    assert!(!password_is_empty(ui));
    click(ui, "calendar-caldav-close");
    assert!(password_is_empty(ui));

    click(ui, "calendar-caldav-open");
    enter(ui, "calendar-caldav-password", "synthetic-reset");
    assert!(!password_is_empty(ui));
    ui.update(|_, app| view.update(app, CalendarView::reset_caldav));
    assert!(password_is_empty(ui));
}
