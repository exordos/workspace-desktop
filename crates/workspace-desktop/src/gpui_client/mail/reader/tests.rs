//! Проверяет действия над приглашением и вложением на демонстрационных данных.

use super::*;
use gpui::{Modifiers, TestAppContext, size};
use std::time::Duration;

/// Готовит письмо с известным идентификатором сценария.
fn message(id: &str) -> ReaderMessage {
    ReaderMessage {
        id: id.into(),
        author: "Анна".into(),
        address: "anna@example.com".into(),
        subject: "Тема".into(),
        time: "12:00".into(),
        body: "Текст".into(),
        read: true,
        starred: false,
    }
}

/// Ошибка приглашения разрешает повтор, после которого виден подтверждённый ответ.
#[gpui::test]
fn invitation_blocks_repeated_click_and_retries(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let (reader, ui) = cx.add_window_view(|_, cx| {
        let mut reader = MailReader::new(Language::Ru, cx);
        reader.open(message("demo-2"), cx);
        reader
    });
    ui.simulate_resize(size(px(1000.), px(700.)));
    ui.run_until_parked();
    let accept = ui
        .debug_bounds("invite-accept")
        .expect("принять приглашение");
    ui.simulate_click(accept.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| assert_eq!(reader.read(app).invitation, InvitationState::Sending));
    ui.simulate_click(accept.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| assert_eq!(reader.read(app).invitation, InvitationState::Sending));
    clock.advance_clock(Duration::from_millis(600));
    ui.run_until_parked();
    ui.read(|app| assert_eq!(reader.read(app).invitation, InvitationState::Failed));
    let retry = ui.debug_bounds("invite-accept").expect("повтор ответа");
    ui.simulate_click(retry.center(), Modifiers::none());
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(600));
    ui.run_until_parked();
    ui.read(|app| assert_eq!(reader.read(app).invitation, InvitationState::Accepted));
}

/// Ошибка скачивания оставляет карточку доступной для повторного действия.
#[gpui::test]
fn attachment_retries_after_failure(cx: &mut TestAppContext) {
    let clock = cx.background_executor.clone();
    let (reader, ui) = cx.add_window_view(|_, cx| {
        let mut reader = MailReader::new(Language::Ru, cx);
        reader.open(message("demo-3"), cx);
        reader
    });
    ui.simulate_resize(size(px(1000.), px(700.)));
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(500));
    ui.run_until_parked();
    let file = ui.debug_bounds("reader-file").expect("карточка файла");
    ui.simulate_click(file.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| assert_eq!(reader.read(app).file, FileState::Downloading));
    clock.advance_clock(Duration::from_millis(500));
    ui.run_until_parked();
    ui.read(|app| assert_eq!(reader.read(app).file, FileState::Failed));
    ui.simulate_click(file.center(), Modifiers::none());
    ui.run_until_parked();
    clock.advance_clock(Duration::from_millis(500));
    ui.run_until_parked();
    ui.read(|app| assert_eq!(reader.read(app).file, FileState::Downloaded));
}

/// Счётчик показывает и скрывает обе записи цепочки приглашения.
#[gpui::test]
fn invitation_thread_expands_two_messages(cx: &mut TestAppContext) {
    let (reader, ui) = cx.add_window_view(|_, cx| {
        let mut reader = MailReader::new(Language::Ru, cx);
        reader.open(message("demo-2"), cx);
        reader
    });
    ui.simulate_resize(size(px(1920.), px(1400.)));
    ui.run_until_parked();
    assert!(ui.debug_bounds("reader-chain-1").is_none());
    let thread = ui.debug_bounds("reader-thread").expect("счётчик цепочки");
    let reply = ui.debug_bounds("reader-reply").expect("действие ответа");
    assert!(thread.origin.x < reply.origin.x);
    ui.simulate_click(thread.center(), Modifiers::none());
    ui.run_until_parked();
    assert!(ui.debug_bounds("reader-chain-1").is_some());
    assert!(ui.debug_bounds("reader-chain-2").is_some());
    ui.simulate_click(thread.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| assert!(!reader.read(app).thread_open));
}

/// Недоступное письмо остаётся непрочитанным до успешного повтора.
#[gpui::test]
fn unavailable_message_is_read_only_after_retry(cx: &mut TestAppContext) {
    let (reader, ui) = cx.add_window_view(|_, cx| {
        let mut reader = MailReader::new(Language::Ru, cx);
        let mut unavailable = message("demo-5");
        unavailable.read = false;
        reader.open(unavailable, cx);
        reader
    });
    ui.simulate_resize(size(px(1000.), px(700.)));
    ui.run_until_parked();
    ui.read(|app| assert!(!reader.read(app).message.as_ref().unwrap().read));
    let retry = ui.debug_bounds("reader-retry").expect("повтор открытия");
    ui.simulate_click(retry.center(), Modifiers::none());
    ui.run_until_parked();
    ui.read(|app| assert!(reader.read(app).message.as_ref().unwrap().read));
}
