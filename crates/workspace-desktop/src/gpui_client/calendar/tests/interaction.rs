//! Проверяет клики по работающим строкам календарей и плиткам событий.

use gpui::{Modifiers, TestAppContext, px, size};
use uuid::Uuid;

use super::*;

/// Проверяет, что строка календаря меняет видимость через намерение владельцу.
#[gpui::test]
fn calendar_row_emits_visibility_change(cx: &mut TestAppContext) {
    let date = day(2024, 5, 15);
    let calendar_id = Uuid::from_u128(77);
    let mut snapshot = state(date);
    snapshot.calendars.push(super::super::CalendarSource {
        writable: true, // Тестовый календарь доступен для записи.
        id: calendar_id,
        name: "Работа".into(),
        color: 0x4f7bd9,
        visible: true,
    });
    let (view, ui) = cx.add_window_view(|_, cx| CalendarView::new(snapshot, cx));
    ui.simulate_resize(size(px(1500.), px(900.)));
    ui.run_until_parked();
    let intents = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = intents.clone();
    ui.update(|_, app| {
        app.subscribe(&view, move |_, intent: &CalendarIntent, _| {
            received.borrow_mut().push(intent.clone())
        })
        .detach();
    });
    let row = ui
        .debug_bounds("calendar-row-00000000-0000-0000-0000-00000000004d")
        .expect("строка календаря видна");
    ui.simulate_click(row.center(), Modifiers::none());
    ui.run_until_parked();
    assert_eq!(
        &*intents.borrow(),
        &[CalendarIntent::SetCalendarVisibility {
            id: calendar_id,
            visible: false,
        }]
    );
}

/// Проверяет, что ошибка периода в боковом списке предлагает повторную загрузку.
#[gpui::test]
fn period_error_retry_emits_current_range(cx: &mut TestAppContext) {
    let date = day(2024, 5, 15);
    let mut snapshot = state(date);
    snapshot.load = LoadState::Error("Нет соединения".into());
    let (view, ui) = cx.add_window_view(|_, cx| CalendarView::new(snapshot, cx));
    ui.simulate_resize(size(px(1500.), px(900.)));
    ui.run_until_parked();
    let intents = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = intents.clone();
    ui.update(|_, app| {
        app.subscribe(&view, move |_, intent: &CalendarIntent, _| {
            received.borrow_mut().push(intent.clone())
        })
        .detach();
    });
    let retry = ui
        .debug_bounds("calendar-retry")
        .expect("ошибка периода предлагает повтор");
    ui.simulate_click(retry.center(), Modifiers::none());
    ui.run_until_parked();
    let range = visible_range(date, CalendarMode::Week);
    assert_eq!(
        &*intents.borrow(),
        &[CalendarIntent::RetrySchedule {
            start: range.start,
            end_exclusive: range.end_exclusive,
        }]
    );
}
