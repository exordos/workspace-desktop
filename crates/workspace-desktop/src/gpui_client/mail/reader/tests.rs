//! Проверяет геометрию чтения, приглашения и скачивание вложений.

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

/// Держит действия и строку автора в границах панели при изменении ширины.
#[gpui::test]
fn live_toolbar_wraps_and_keeps_message_header_aligned(cx: &mut TestAppContext) {
    let (_, ui) = cx.add_window_view(|_, cx| {
        let mut reader = MailReader::live(Language::Ru, cx.focus_handle().tab_stop(true), cx);
        let mut message = message("mail");
        message.author = "Анна Александровна ".repeat(8);
        message.address = format!("{}@example.com", "annalongaddress".repeat(10));
        message.time = "13 авг. 2026 (12 дней назад)".into();
        reader.show_loaded(message, cx);
        let folder = uuid::Uuid::from_u128(1);
        reader.set_actions(
            true,
            false,
            ReaderActions {
                folders: vec![(folder, "Архив".into())],
                archive: Some(folder),
                trash: Some(workspace_core::mail::MessageAction::Trash(folder)),
                ..Default::default()
            },
            cx,
        );
        reader
    });
    let ids = [
        "reader-back",
        "reader-archive",
        "reader-read",
        "reader-trash",
        "reader-move",
        "reader-star",
        "reader-toolbar-reply",
        "reader-toolbar-forward",
    ];
    // Из ширины окна вычтены боковая панель почты и два отступа по 20 пикселей.
    for (width, wraps) in [(1563., false), (923., false), (343., true), (244., true)] {
        ui.simulate_resize(size(px(width), px(700.)));
        ui.run_until_parked();
        let bar = ui.debug_bounds("reader-toolbar").expect("панель действий");
        let content = ui
            .debug_bounds("mail-reader-content")
            .expect("текст письма");
        let buttons = ids.map(|id| ui.debug_bounds(id).unwrap_or_else(|| panic!("{id}")));
        for (index, button) in buttons.iter().enumerate() {
            assert_eq!(button.size, size(px(40.), px(40.)));
            assert!(button.left() >= bar.left() && button.right() <= bar.right());
            assert!(button.top() >= bar.top() && button.bottom() <= bar.bottom());
            for next in &buttons[index + 1..] {
                assert!(
                    button.bottom() <= next.top() || button.right() <= next.left(),
                    "{} перекрывает соседнее действие при ширине {width}",
                    ids[index],
                );
            }
        }
        assert_eq!(buttons[0].left(), bar.left());
        assert_eq!(buttons[1].left() - buttons[0].right(), px(8.));
        assert_eq!(buttons[7].right(), bar.right());
        assert_eq!(buttons[5].top() > buttons[0].top(), wraps);
        assert!(bar.bottom() < content.top());

        let address = ui
            .debug_bounds("reader-address")
            .expect("адрес отправителя");
        let time = ui.debug_bounds("reader-time").expect("дата письма");
        assert!(address.right() < time.left() || address.bottom() <= time.top());
        if width >= 343. {
            assert_eq!(address.bottom(), time.bottom());
        }
        assert!(time.right() <= content.right());
        for id in ["reader-reply", "reader-reply-all", "reader-forward"] {
            let reply = ui.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
            assert!(reply.left() >= content.left() && reply.right() <= content.right());
        }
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
