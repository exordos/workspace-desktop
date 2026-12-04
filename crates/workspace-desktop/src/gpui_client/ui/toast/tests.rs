//! Проверяет срок показа тоста на управляемых часах GPUI.

use std::time::Duration;

use gpui::{AppContext, Entity, TestAppContext};

use super::{Toast, ToastHost, ToastPosition};

/// Показывает тост через общий хост и даёт таймеру запуститься.
fn show_toast(host: &Entity<ToastHost>, cx: &mut TestAppContext, toast: Toast) {
    cx.update(|app| host.update(app, |host, cx| host.show(toast, cx)));
    cx.run_until_parked();
}

/// Читает текст активного тоста или None после его закрытия.
fn active_message(host: &Entity<ToastHost>, cx: &TestAppContext) -> Option<String> {
    cx.read(|app| {
        host.read(app)
            .toast
            .as_ref()
            .map(|toast| toast.message.to_string())
    })
}

/// Старый срок не закрывает заменённый тост, а новый истекает в свой срок.
#[gpui::test]
fn replacement_toast_keeps_its_own_timeout(cx: &mut TestAppContext) {
    let clock = cx.executor();
    let host = cx.update(|app| app.new(ToastHost::new));

    show_toast(
        &host,
        cx,
        Toast::new("Старое сообщение", ToastPosition::TopLeft)
            .with_duration(Duration::from_millis(100)),
    );
    assert_eq!(
        active_message(&host, cx).as_deref(),
        Some("Старое сообщение")
    );

    clock.advance_clock(Duration::from_millis(50));
    show_toast(
        &host,
        cx,
        Toast::new("Новое сообщение", ToastPosition::BottomRight)
            .with_duration(Duration::from_millis(100)),
    );

    clock.advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    assert_eq!(
        active_message(&host, cx).as_deref(),
        Some("Новое сообщение")
    );

    clock.advance_clock(Duration::from_millis(49));
    cx.run_until_parked();
    assert_eq!(
        active_message(&host, cx).as_deref(),
        Some("Новое сообщение")
    );

    clock.advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(active_message(&host, cx), None);
}
