//! Проверяет горизонтальные жесты, выбор недели и сохранение вертикальной позиции.

use std::{cell::RefCell, rc::Rc, time::Duration};

use chrono::{Duration as CalendarDuration, NaiveDate};
use gpui::{Modifiers, ScrollDelta, ScrollWheelEvent, TestAppContext, TouchPhase, point, px, size};

use super::{CalendarEvent, CalendarIntent, CalendarMode, CalendarState, CalendarView, LoadState};
use crate::gpui_client::Language;

/// Возвращает фиксированную дату для навигационных проверок.
fn date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2024, 5, 15).unwrap()
}

/// Создаёт пустое недельное состояние с готовой загрузкой.
fn state() -> CalendarState {
    let date = date();
    CalendarState {
        language: Language::Ru,
        today: date,
        now: date.and_hms_opt(12, 0, 0).unwrap(),
        current_date: date,
        mode: CalendarMode::Week,
        calendars: Vec::new(),
        events: Vec::<CalendarEvent>::new(),
        load: LoadState::Ready,
        selected_event: None,
        details: None,
        details_load: LoadState::Ready,
    }
}

/// Отправляет нативное колесо прокрутки в область недельного календаря.
fn scroll(ui: &mut gpui::VisualTestContext, x: f32, y: f32) {
    let viewport = ui
        .debug_bounds("calendar-week-body-viewport")
        .expect("недельная прокрутка видна");
    ui.simulate_event(ScrollWheelEvent {
        position: viewport.center(),
        delta: ScrollDelta::Pixels(point(px(x), px(y))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    ui.run_until_parked();
}

/// Горизонтальные жесты меняют неделю в обе стороны, а короткий жест сохраняет её.
#[gpui::test]
fn horizontal_swipe_moves_and_recenters_week(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let (view, mut ui) = cx.add_window_view(|_, cx| CalendarView::new(state(), cx));
    ui.simulate_resize(size(px(1500.), px(900.)));
    ui.run_until_parked();
    let intents = Rc::new(RefCell::new(Vec::new()));
    let received = Rc::clone(&intents);
    ui.update(|_, app| {
        app.subscribe(&view, move |_, intent: &CalendarIntent, _| {
            received.borrow_mut().push(intent.clone());
        })
        .detach();
    });

    let initial_y = ui.read(|app| view.read(app).week_scroll.offset().y);
    let initial_x = ui.read(|app| view.read(app).week_horizontal_scroll.offset().x);
    let week_width = ui.read(|app| view.read(app).week_day_width.get() * 7.);
    scroll(&mut ui, -week_width * 0.8, 0.);
    let after_scroll_x = ui.read(|app| view.read(app).week_horizontal_scroll.offset().x);
    assert!(
        after_scroll_x < initial_x,
        "горизонтальный wheel сдвигает трек: {initial_x:?} -> {after_scroll_x:?}"
    );
    clock.advance_clock(Duration::from_millis(180));
    ui.run_until_parked();
    ui.read(|app| {
        assert_eq!(
            view.read(app).state.current_date,
            date() + CalendarDuration::days(7)
        );
        assert_eq!(view.read(app).week_scroll.offset().y, initial_y);
    });
    assert!(
        intents
            .borrow()
            .contains(&CalendarIntent::SetDate(date() + CalendarDuration::days(7)))
    );

    scroll(&mut ui, week_width * 0.8, 0.);
    clock.advance_clock(Duration::from_millis(180));
    ui.run_until_parked();
    ui.read(|app| assert_eq!(view.read(app).state.current_date, date()));

    scroll(&mut ui, -60., 0.);
    clock.advance_clock(Duration::from_millis(180));
    ui.run_until_parked();
    ui.read(|app| assert_eq!(view.read(app).state.current_date, date()));
}

/// Вертикальный wheel остаётся на временной шкале и не выбирает соседнюю неделю.
#[gpui::test]
fn vertical_wheel_does_not_change_week(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let (view, mut ui) = cx.add_window_view(|_, cx| CalendarView::new(state(), cx));
    ui.simulate_resize(size(px(760.), px(620.)));
    ui.run_until_parked();
    let initial_x = ui.read(|app| view.read(app).week_horizontal_scroll.offset().x);
    scroll(&mut ui, 0., -400.);
    scroll(&mut ui, -40., -400.);
    clock.advance_clock(Duration::from_millis(180));
    ui.run_until_parked();
    ui.read(|app| {
        assert_eq!(view.read(app).state.current_date, date());
        assert_eq!(view.read(app).week_horizontal_scroll.offset().x, initial_x);
    });
}

/// Часовая ось следует за Y-прокруткой и остаётся закреплённой при X-сдвиге.
#[gpui::test]
fn hour_labels_stay_in_viewport_after_horizontal_scroll(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let (_, mut ui) = cx.add_window_view(|_, cx| CalendarView::new(state(), cx));
    ui.simulate_resize(size(px(1500.), px(900.)));
    ui.run_until_parked();
    let horizontal_viewport = ui.debug_bounds("calendar-week-body-viewport").unwrap();
    let vertical_viewport = ui.debug_bounds("calendar-week-viewport").unwrap();
    let initial_hour = ui.debug_bounds("calendar-week-hour-9").unwrap();
    assert!(initial_hour.origin.x >= horizontal_viewport.left());
    assert!(initial_hour.right() <= horizontal_viewport.left() + px(70.));
    assert!(initial_hour.origin.y >= vertical_viewport.top());

    scroll(&mut ui, 0., -68.);
    let vertical_viewport = ui.debug_bounds("calendar-week-viewport").unwrap();
    let moved_hour = ui.debug_bounds("calendar-week-hour-10").unwrap();
    assert!(moved_hour.origin.x >= horizontal_viewport.left());
    assert!(moved_hour.right() <= horizontal_viewport.left() + px(70.));
    assert!(
        moved_hour.origin.y >= vertical_viewport.top(),
        "label {moved_hour:?} is above viewport {vertical_viewport:?}"
    );

    let vertical_top_before_x = vertical_viewport.top();
    let horizontal_top_before_x = horizontal_viewport.top();
    scroll(&mut ui, -60., 0.);
    clock.advance_clock(Duration::from_millis(180));
    ui.run_until_parked();
    let vertical_viewport = ui.debug_bounds("calendar-week-viewport").unwrap();
    let horizontal_viewport = ui.debug_bounds("calendar-week-body-viewport").unwrap();
    let after_horizontal = ui.debug_bounds("calendar-week-hour-10").unwrap();
    assert_eq!(after_horizontal.origin.x, moved_hour.origin.x);
    assert_eq!(after_horizontal.origin.y, moved_hour.origin.y);
    assert_eq!(vertical_viewport.top(), vertical_top_before_x);
    assert_eq!(horizontal_viewport.top(), horizontal_top_before_x);
}

/// Команды «Сегодня» и стрелка отменяют отложенный итог предыдущего жеста.
#[gpui::test]
fn navigation_commands_cancel_pending_week_settle(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let mut snapshot = state();
    snapshot.today = date() + CalendarDuration::days(1);
    let (view, mut ui) = cx.add_window_view(|_, cx| CalendarView::new(snapshot, cx));
    ui.simulate_resize(size(px(1500.), px(900.)));
    ui.run_until_parked();
    let week_width = ui.read(|app| view.read(app).week_day_width.get() * 7.);

    scroll(&mut ui, -week_width * 0.8, 0.);
    let today = ui.debug_bounds("calendar-today").unwrap();
    ui.simulate_click(today.center(), Modifiers::none());
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(180));
    ui.run_until_parked();
    ui.read(|app| {
        assert_eq!(
            view.read(app).state.current_date,
            date() + CalendarDuration::days(1)
        );
    });

    scroll(&mut ui, -week_width * 0.8, 0.);
    let next = ui.debug_bounds("calendar-next").unwrap();
    ui.simulate_click(next.center(), Modifiers::none());
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(180));
    ui.run_until_parked();
    ui.read(|app| {
        assert_eq!(
            view.read(app).state.current_date,
            date() + CalendarDuration::days(8)
        );
    });
}
